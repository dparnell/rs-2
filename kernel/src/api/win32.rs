//! Kernel support for rs2's Win32 layer (docs/WIN32.md): Windows PE
//! programs run as OS/2 processes whose KERNEL32 is rs2's W32KERN and
//! whose NTDLL is W32NTDLL.
//!
//! **Exceptions** are dispatched as Windows NT does it: a CPU exception in
//! a Win32 process is not walked through the handler chain by the kernel
//! (Win32's handlers take other records and return other values than
//! OS/2's) but handed to a dispatcher in user mode, W32NTDLL's, which the
//! kernel calls with an EXCEPTION_RECORD and a CONTEXT in Windows' layout
//! on the thread's stack, as NT calls KiUserExceptionDispatcher. The
//! dispatcher walks the frames at FS:[0], and resumes with
//! `Rs2W32Continue` or gives up with `Rs2W32Unhandled`. The stack grows
//! through its guard page without asking the handlers, as on Windows.
//!
//! | Ordinal | Call |
//! |---------|------|
//! | 430 | `Rs2W32Init(ULONG pfnDispatcher)`: the dispatcher, called as `cdecl (PEXCEPTION_RECORD, PCONTEXT)` |
//! | 431 | `Rs2W32Continue(PCONTEXT)`: resume the thread in that context (NtContinue) |
//! | 432 | `Rs2W32Unhandled(PEXCEPTION_RECORD, PCONTEXT)`: nobody handled it: the default action (the process ends, POPUPLOG) |
//! | 433 | `Rs2W32Modules(PULONG pBuf, ULONG cMax)`: the PE modules the process uses, dependencies first, as (image base, module handle) pairs, at most `cMax`; returns how many there are |
//! | 434 | `Rs2W32AllocAt(ULONG addr, ULONG cb, ULONG fl)`: private memory at `addr` (64 KB aligned; PAG_ flags), as VirtualAlloc with an address reserves it |
//! | 435 | `Rs2W32DebugRaise(PEXCEPTION_RECORD)`: a debugger's first chance at a software exception (RaiseException, OutputDebugString), as Windows gives it one: 1 if the debugger handled it (the caller goes on after the raise), 0 if not or there is no debugger |
//! | 436 | `Rs2W32ProcessMemory(ULONG pid, ULONG addr, PVOID pBuf, ULONG cb, ULONG fWrite, PULONG pcbDone)`: read (or write, `fWrite` 1) another process's memory, as Read/WriteProcessMemory: what its pages allow it to read (or to be written as a debugger writes, whatever their protection), up to the first page that is not there; 0, ERROR_PARTIAL_COPY (299) or ERROR_INVALID_PROCID |
//! | 437 | `Rs2W32QueryMemEx(ULONG pid, ULONG addr, PULONG pcb, PULONG pFlag)`: DosQueryMem on another process's memory (VirtualQueryEx) |
//! | 438 | `Rs2W32ModuleExports(ULONG hmte, PSZ pszPrefix, PBYTE pBuf, ULONG cb)`: the named exports of a module whose names start with the prefix (left out of them): for each the address (ULONG), the ordinal (USHORT), the name's length (BYTE) and the name; nothing is written when they take more than `cb` bytes. Returns the bytes they take |
//! | 439 | `Rs2W32PeekPipe(HFILE hf, PVOID pBuf, ULONG cb, PULONG pcbRead, PULONG pcbAvail)`: PeekNamedPipe, for anonymous pipes too (npipe.rs): ERROR_BROKEN_PIPE when all is read and the other end is closed, ERROR_BAD_PIPE for a file |
//! | 440 | `Rs2W32ThreadContext(ULONG tid, PCONTEXT pctx, ULONG fSet)`: Get/SetThreadContext (its ContextFlags say what) of another thread of the process, stopped first if it runs (the caller has suspended it) |
//! | 441 | `Rs2W32SuspendThread(ULONG tid, ULONG fResume, PULONG pcPrev)`: SuspendThread and ResumeThread with the suspend count there was |
//! | 442 | `Rs2W32FileId(HFILE hf, PULONG pid)`: the drive and 64 bits that tell the file a handle is of, for GetFileInformationByHandle |
//! | 443 | `Rs2W32PatchCode(ULONG addr, ULONG cb, ULONG fWrite)`: pages of a system DLL's code become the process's own and writable (`fWrite` 1), or read-only again (0), for VirtualProtect; ERROR_INVALID_ADDRESS if they are no such code |
//! | 444 | `Rs2W32AllocMemEx(ULONG pid, ULONG addr, ULONG cb, ULONG fl, PULONG pBase)`: VirtualAllocEx with MEM_RESERVE in another process (PAG_ flags; `addr` 0 for anywhere); `cb` 0: the object at `addr` is freed |
//! | 445 | `Rs2W32KillProcess(ULONG pid, ULONG code)`: TerminateProcess of another Win32 process, whosever child it is, with its exit code |
//! | 446 | `Rs2W32Stacks(ULONG pid)`: to the serial log, where each thread of a process is and the calls that led there (what a program that stands still waits for) |
//! | 452 | `Rs2W32FilePath(HFILE hf, PSZ pBuf, ULONG cb)`: the full path of the file a handle is of, or a named pipe's name, for GetFinalPathNameByHandle |
//! | 453 | `Rs2W32PipePid(HFILE hf, ULONG fServer, PULONG pPid)`: the process at the server's or the client's end of a named pipe |
//! | 447 | `Rs2W32PostSem(ULONG pid, HEV hev)`: post an event semaphore of another Win32 process (W32KERN's DuplicateHandle wakes the waiters of an object it has made a shared one) |
//! | 462 | `Rs2W32NoAccess(PVOID addr, SIZE_T cb)`: every access of the program's to these committed pages is an access violation (PAGE_NOACCESS), until DosSetMem gives them an access again |

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::exceptions::{default_action, xcpt};
use super::Ctx;
use crate::arch::gdt::{TIB_SEL, USER_CS, USER_DS};
use crate::arch::idt::TrapFrame;
use crate::loader::{Format, Module};
use crate::task::process::{teb, Process};
use crate::task::thread::{FpuState, State, Thread};
use crate::vm;

/// NT status codes the kernel raises.
pub mod status {
    pub const ACCESS_VIOLATION: u32 = 0xC000_0005;
    pub const DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
    pub const BREAKPOINT: u32 = 0x8000_0003;
    pub const SINGLE_STEP: u32 = 0x8000_0004;
    pub const ARRAY_BOUNDS_EXCEEDED: u32 = 0xC000_008C;
    pub const FLOAT_DENORMAL_OPERAND: u32 = 0xC000_008D;
    pub const FLOAT_DIVIDE_BY_ZERO: u32 = 0xC000_008E;
    pub const FLOAT_INEXACT_RESULT: u32 = 0xC000_008F;
    pub const FLOAT_INVALID_OPERATION: u32 = 0xC000_0090;
    pub const FLOAT_OVERFLOW: u32 = 0xC000_0091;
    pub const FLOAT_STACK_CHECK: u32 = 0xC000_0092;
    pub const FLOAT_UNDERFLOW: u32 = 0xC000_0093;
    pub const INTEGER_DIVIDE_BY_ZERO: u32 = 0xC000_0094;
    pub const INTEGER_OVERFLOW: u32 = 0xC000_0095;
    pub const PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
    pub const ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
    pub const STACK_OVERFLOW: u32 = 0xC000_00FD;
}

const RECORD_SIZE: u32 = 0x50;
const CONTEXT_SIZE: u32 = 0x2cc;

/// CONTEXT (i386) field offsets and flags.
mod ctx {
    pub const FLAGS: u32 = 0x00;
    pub const GS: u32 = 0x8c;
    pub const FS: u32 = 0x90;
    pub const ES: u32 = 0x94;
    pub const DS: u32 = 0x98;
    pub const EDI: u32 = 0x9c;
    pub const ESI: u32 = 0xa0;
    pub const EBX: u32 = 0xa4;
    pub const EDX: u32 = 0xa8;
    pub const ECX: u32 = 0xac;
    pub const EAX: u32 = 0xb0;
    pub const EBP: u32 = 0xb4;
    pub const EIP: u32 = 0xb8;
    pub const CS: u32 = 0xbc;
    pub const EFLAGS: u32 = 0xc0;
    pub const ESP: u32 = 0xc4;
    pub const SS: u32 = 0xc8;

    pub const I386: u32 = 0x0001_0000;
    pub const CONTROL: u32 = 0x01;
    pub const INTEGER: u32 = 0x02;
    pub const SEGMENTS: u32 = 0x04;
    pub const FLOATING_POINT: u32 = 0x08;
    pub const EXTENDED: u32 = 0x20;
    /// FLOATING_SAVE_AREA (FSAVE's 108 bytes and Cr0NpxState).
    pub const FLOAT: usize = 0x1c;
    /// ExtendedRegisters (FXSAVE's 512 bytes).
    pub const FX: usize = 0xcc;
}

fn is_w32(p: &Process) -> bool {
    p.w32.load(Ordering::Relaxed) != 0
}

/// A 32- or 64-bit Windows program.
pub fn is_windows(p: &Process) -> bool {
    is_w32(p) || p.w64.load(Ordering::Relaxed) != 0
}

/// Rs2W32Init(pfnDispatcher)
pub fn init(c: &mut Ctx) -> u32 {
    if !is_w32(&c.process) {
        return super::err::NOT_SUPPORTED;
    }
    c.process.w32_dispatch.store(c.arg(0), Ordering::Relaxed);
    0
}

/// The NT code and parameters of a CPU exception.
pub(super) fn translate(f: &TrapFrame) -> (u32, Vec<u32>) {
    use status::*;
    match f.vector {
        0 => (INTEGER_DIVIDE_BY_ZERO, Vec::new()),
        1 => (SINGLE_STEP, Vec::new()),
        3 => (BREAKPOINT, alloc::vec![0]),
        4 => (INTEGER_OVERFLOW, Vec::new()),
        5 => (ARRAY_BOUNDS_EXCEEDED, Vec::new()),
        6 => (ILLEGAL_INSTRUCTION, Vec::new()),
        14 => {
            let addr = crate::task::fault_addr() as u32;
            // 0 read, 1 write, 8 execute (instruction fetch).
            let rw = if f.error & 0x10 != 0 { 8 } else if f.error & 2 != 0 { 1 } else { 0 };
            (ACCESS_VIOLATION, alloc::vec![rw, addr])
        }
        16 | 19 => {
            let k = super::exceptions::fpu_fault(f.vector);
            ([FLOAT_INVALID_OPERATION, FLOAT_STACK_CHECK, FLOAT_DENORMAL_OPERAND, FLOAT_DIVIDE_BY_ZERO, FLOAT_OVERFLOW, FLOAT_UNDERFLOW, FLOAT_INEXACT_RESULT][k], Vec::new())
        }
        17 => (DATATYPE_MISALIGNMENT, Vec::new()),
        _ => (ACCESS_VIOLATION, alloc::vec![0, 0xffff_ffff]),
    }
}

/// The OS/2 code for an NT code (the default action's report).
pub(super) fn os2_code(code: u32) -> u32 {
    use status::*;
    match code {
        INTEGER_DIVIDE_BY_ZERO => xcpt::INTEGER_DIVIDE_BY_ZERO,
        INTEGER_OVERFLOW => xcpt::INTEGER_OVERFLOW,
        ILLEGAL_INSTRUCTION => xcpt::ILLEGAL_INSTRUCTION,
        PRIVILEGED_INSTRUCTION => xcpt::PRIVILEGED_INSTRUCTION,
        BREAKPOINT => xcpt::BREAKPOINT,
        SINGLE_STEP => xcpt::SINGLE_STEP,
        ARRAY_BOUNDS_EXCEEDED => xcpt::ARRAY_BOUNDS_EXCEEDED,
        DATATYPE_MISALIGNMENT => xcpt::DATATYPE_MISALIGNMENT,
        FLOAT_DENORMAL_OPERAND..=FLOAT_UNDERFLOW => xcpt::FLOAT_INVALID_OPERATION,
        ACCESS_VIOLATION | STACK_OVERFLOW => xcpt::ACCESS_VIOLATION,
        c => c,
    }
}

fn put(b: &mut [u8], o: u32, v: u32) {
    b[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
}

fn get(b: &[u8], o: u32) -> u32 {
    u32::from_le_bytes([b[o as usize], b[o as usize + 1], b[o as usize + 2], b[o as usize + 3]])
}

/// A CPU exception in a Win32 process: to W32NTDLL's dispatcher. False if
/// there is none (the process has not set it up yet, or the thread is not
/// in flat 32-bit code).
pub fn deliver(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>) -> bool {
    let (code, info) = translate(f);
    deliver_code(f, p, t, code, info)
}

/// Pages a Win32 stack keeps for its STACK_OVERFLOW handlers: when the
/// guard page reaches them they are committed and the thread gets
/// STACK_OVERFLOW instead of more stack, as on Windows (Delphi makes it
/// EStackOverflow). The lowest page of the reservation stays reserved,
/// so overflowing again is an access violation with no stack to handle
/// it: the process ends.
const STACK_RESERVE_PAGES: u32 = 4;

/// A guard page fault at `addr` in a Win32 process: true if it was at the
/// end of the thread's stack and STACK_OVERFLOW was raised.
pub fn stack_overflow(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>, addr: u32, write: bool) -> bool {
    if !is_w32(p) || f.cs as u16 != USER_CS || f.ss as u16 != USER_DS {
        return false;
    }
    let page = addr & !(vm::PAGE - 1);
    {
        let mut s = p.space.lock();
        let Some(base) = s.region(page).map(|r| r.base) else { return false };
        // Only a stack: the faulting thread's own.
        let esp = f.rsp as u32;
        if s.region(esp).map(|r| r.base) != Some(base) && s.region(esp.wrapping_add(16)).map(|r| r.base) != Some(base) {
            return false;
        }
        if page >= base + STACK_RESERVE_PAGES * vm::PAGE {
            return false;
        }
        let low = base + vm::PAGE;
        if page > low {
            let _ = s.set_mem(low, page - low, vm::pag::COMMIT | vm::pag::READ | vm::pag::WRITE);
        }
        if s.fault_in(addr, write) != vm::Fault::Resolved {
            return false;
        }
        let tib = t.tib();
        s.poke_bytes(tib + teb::STACK_LIMIT, &low.min(page).to_le_bytes());
    }
    if super::tracing() {
        crate::trace!("    win32 stack overflow at {addr:x}, eip {:x}", f.rip);
    }
    let rw = if write { 1 } else { 0 };
    if deliver_code(f, p, t, status::STACK_OVERFLOW, alloc::vec![rw, addr]) {
        return true;
    }
    default_action(f, p, t, xcpt::ACCESS_VIOLATION);
    true
}

/// Hand an exception with this NT code to W32NTDLL's dispatcher.
fn deliver_code(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>, code: u32, info: Vec<u32>) -> bool {
    let dispatcher = p.w32_dispatch.load(Ordering::Relaxed);
    if dispatcher == 0 || f.cs as u16 != USER_CS || f.ss as u16 != USER_DS {
        return false;
    }
    let mut cf = *f;
    let mut address = f.rip as u32;
    if f.vector == 3 {
        // The breakpoint's address, where Windows' context points too.
        address = address.wrapping_sub(1);
        cf.rip = address as u64;
    }
    if f.vector == 1 {
        // A single step is over once it is reported, as on Windows.
        cf.rflags &= !0x100;
    }
    if super::tracing() {
        crate::trace!("    win32 exception {code:x} {info:x?} at {address:x} esp {:x}", f.rsp);
    }
    let esp = (f.rsp as u32).wrapping_sub(512) & !15;
    let context = esp.wrapping_sub(CONTEXT_SIZE + super::xstate::room() as u32) & !15;
    let record = context.wrapping_sub(RECORD_SIZE) & !15;
    let mut r = alloc::vec![0u8; RECORD_SIZE as usize];
    put(&mut r, 0, code);
    put(&mut r, 4, 0);
    put(&mut r, 8, 0);
    put(&mut r, 12, address);
    put(&mut r, 16, info.len() as u32);
    for (i, v) in info.iter().take(15).enumerate() {
        put(&mut r, 20 + i as u32 * 4, *v);
    }
    let mut cx = save_context(&cf);
    save_float(&mut cx, &live_fpu());
    let ext = super::xstate::save(context as u64, CONTEXT_SIZE as usize);
    if !ext.is_empty() {
        let flags = get(&cx, ctx::FLAGS);
        put(&mut cx, ctx::FLAGS, flags | super::xstate::FLAG);
        cx.extend_from_slice(&ext);
    }
    let sp = record.wrapping_sub(12);
    let mut args = alloc::vec![0u8; 12];
    put(&mut args, 4, record);
    put(&mut args, 8, context);
    {
        let mut s = p.space.lock();
        if !(s.poke_bytes(record, &r) && s.poke_bytes(context, &cx) && s.poke_bytes(sp, &args)) {
            // No stack left for the records: the default action.
            return false;
        }
    }
    let _ = t;
    f.rip = dispatcher as u64;
    f.rsp = sp as u64;
    f.cs = USER_CS as u64;
    f.ss = USER_DS as u64;
    f.ds = USER_DS as u64;
    f.es = USER_DS as u64;
    f.fs = TIB_SEL as u64;
    f.rflags = 0x202;
    true
}

fn save_context(f: &TrapFrame) -> Vec<u8> {
    let mut b = alloc::vec![0u8; CONTEXT_SIZE as usize];
    put(&mut b, ctx::FLAGS, ctx::I386 | ctx::CONTROL | ctx::INTEGER | ctx::SEGMENTS);
    put(&mut b, ctx::GS, f.gs as u32);
    put(&mut b, ctx::FS, f.fs as u32);
    put(&mut b, ctx::ES, f.es as u32);
    put(&mut b, ctx::DS, f.ds as u32);
    put(&mut b, ctx::EDI, f.rdi as u32);
    put(&mut b, ctx::ESI, f.rsi as u32);
    put(&mut b, ctx::EBX, f.rbx as u32);
    put(&mut b, ctx::EDX, f.rdx as u32);
    put(&mut b, ctx::ECX, f.rcx as u32);
    put(&mut b, ctx::EAX, f.rax as u32);
    put(&mut b, ctx::EBP, f.rbp as u32);
    put(&mut b, ctx::EIP, f.rip as u32);
    put(&mut b, ctx::CS, f.cs as u32);
    put(&mut b, ctx::EFLAGS, f.rflags as u32);
    put(&mut b, ctx::ESP, f.rsp as u32);
    put(&mut b, ctx::SS, f.ss as u32);
    b
}

/// The current thread's FPU and SSE registers (the kernel uses neither).
pub(super) fn live_fpu() -> Box<FpuState> {
    let mut fx = Box::new(FpuState([0; 512]));
    unsafe { core::arch::asm!("fxsave64 [{}]", in(reg) fx.0.as_mut_ptr(), options(nostack)) };
    fx
}

/// Put the FPU and SSE registers in a CONTEXT.
fn save_float(b: &mut [u8], fx: &FpuState) {
    b[ctx::FLOAT..ctx::FLOAT + 108].copy_from_slice(&super::debug::fsave_from_fxsave(&fx.0));
    b[ctx::FX..ctx::FX + 512].copy_from_slice(&fx.0);
    let flags = get(b, ctx::FLAGS);
    put(b, ctx::FLAGS, flags | ctx::I386 | ctx::FLOATING_POINT | ctx::EXTENDED);
}

/// The FPU and SSE registers of a CONTEXT into `fx`: false if its flags
/// name neither part. Both named, the x87 part is FloatSave's, as on
/// Windows (handlers change its control and status words).
fn load_float(b: &[u8], fx: &mut FpuState) -> bool {
    let flags = get(b, ctx::FLAGS);
    if flags & (ctx::FLOATING_POINT | ctx::EXTENDED) == 0 {
        return false;
    }
    if flags & ctx::EXTENDED != 0 {
        fx.0.copy_from_slice(&b[ctx::FX..ctx::FX + 512]);
        // Reserved MXCSR bits make FXRSTOR fault.
        fx.0[26] = 0;
        fx.0[27] = 0;
    }
    if flags & ctx::FLOATING_POINT != 0 {
        super::debug::fxsave_from_fsave(&mut fx.0, &b[ctx::FLOAT..ctx::FLOAT + 108]);
    }
    true
}

/// A user-mode selector, or `dflt` for one that is not (a context must
/// not make the kernel's IRET fault).
pub(super) fn user_sel(v: u32, dflt: u16) -> u64 {
    if v & 3 == 3 && v <= 0xffff { v as u64 } else { dflt as u64 }
}

/// Load a CONTEXT into a trap frame, the parts its flags name.
fn load_context(b: &[u8], f: &mut TrapFrame) {
    let flags = get(b, ctx::FLAGS);
    if flags & ctx::SEGMENTS != 0 {
        f.gs = user_sel(get(b, ctx::GS), 0);
        f.fs = user_sel(get(b, ctx::FS), TIB_SEL);
        f.es = user_sel(get(b, ctx::ES), USER_DS);
        f.ds = user_sel(get(b, ctx::DS), USER_DS);
    }
    if flags & ctx::INTEGER != 0 {
        f.rdi = get(b, ctx::EDI) as u64;
        f.rsi = get(b, ctx::ESI) as u64;
        f.rbx = get(b, ctx::EBX) as u64;
        f.rdx = get(b, ctx::EDX) as u64;
        f.rcx = get(b, ctx::ECX) as u64;
        f.rax = get(b, ctx::EAX) as u64;
    }
    if flags & ctx::CONTROL != 0 {
        f.rbp = get(b, ctx::EBP) as u64;
        f.rip = get(b, ctx::EIP) as u64;
        f.cs = user_sel(get(b, ctx::CS), USER_CS);
        // User code may not set IOPL, VM or other system flags.
        let fl = get(b, ctx::EFLAGS) as u64;
        // TF and RF it may: the CLR's debugger single-steps its own code.
        f.rflags = (f.rflags & !0x1_0dd5) | (fl & 0x1_0dd5) | 0x202;
        f.rsp = get(b, ctx::ESP) as u64;
        f.ss = user_sel(get(b, ctx::SS), USER_DS);
    }
}

/// Rs2W32Continue(pContext)
pub fn cont(c: &mut Ctx) -> u32 {
    let mut b = alloc::vec![0u8; CONTEXT_SIZE as usize];
    let at = c.arg(0);
    if !c.read(at, &mut b) {
        return super::err::INVALID_ADDRESS;
    }
    load_context(&b, c.f);
    let mut fx = live_fpu();
    if load_float(&b, &mut fx) {
        unsafe { core::arch::asm!("fxrstor64 [{}]", in(reg) fx.0.as_ptr(), options(nostack)) };
    }
    if get(&b, ctx::FLAGS) & super::xstate::FLAG != 0 {
        super::xstate::load(at as u64, CONTEXT_SIZE as usize, &mut |a, b| c.read(a as u32, b));
    }
    c.no_return = true;
    0
}

pub(super) fn other_thread(c: &Ctx, tid: u32) -> Option<Arc<Thread>> {
    c.process.threads.lock().iter().find(|t| t.tid == tid && t.state() != State::Dead).cloned()
}

/// Wait until `t`, which has been suspended, is off its CPU: it enters the
/// kernel (made to, if it runs user code) and is held there.
pub(super) fn settle(t: &Thread) -> bool {
    let running = || t.state() == State::Running && t.on_cpu.load(Ordering::Acquire);
    for i in 0..1000 {
        if !running() {
            return true;
        }
        if i % 10 == 0 {
            let me = crate::smp::this().bit();
            for cpu in crate::smp::online().filter(|cpu| cpu.bit() != me) {
                crate::smp::kick(cpu);
            }
        }
        // It is usually a matter of microseconds.
        for _ in 0..2000 {
            if !running() {
                return true;
            }
            core::hint::spin_loop();
        }
        crate::task::sched::sleep_ms(1);
    }
    false
}

/// Rs2W32ThreadContext(tid, pctx, fSet)
pub fn thread_context(c: &mut Ctx) -> u32 {
    let (tid, pctx, set) = (c.arg(0), c.arg(1), c.arg(2) != 0);
    if c.process.w64.load(Ordering::Relaxed) != 0 {
        return super::win64::thread_context(c, tid, pctx as u64, set);
    }
    let Some(t) = other_thread(c, tid).filter(|t| !Arc::ptr_eq(t, &c.thread)) else {
        return super::err::INVALID_THREADID;
    };
    let mut b = alloc::vec![0u8; CONTEXT_SIZE as usize];
    // A caller that asks for no extended registers may pass the CONTEXT
    // of before them.
    let want = c.read_u32(pctx).unwrap_or(0);
    let n = if want & ctx::EXTENDED != 0 { CONTEXT_SIZE as usize } else { ctx::FX };
    if !c.read(pctx, &mut b[..n]) {
        return super::err::INVALID_ADDRESS;
    }
    if !settle(&t) {
        return super::err::TIMEOUT;
    }
    if set {
        load_context(&b, t.user_frame());
        let fpu = unsafe { &mut *t.fpu.get() };
        load_float(&b, &mut fpu.fx);
        fpu.set_used(3);
        if want & super::xstate::FLAG != 0 {
            super::xstate::set(pctx as u64, CONTEXT_SIZE as usize, fpu, &mut |a, b| c.read(a as u32, b));
        }
        t.fpu_cpu.store(0, core::sync::atomic::Ordering::Relaxed);
        return 0;
    }
    let f = *t.user_frame();
    let mut full = save_context(&f);
    let fpu = unsafe { &*t.fpu.get() };
    save_float(&mut full, &fpu.fx);
    if want & super::xstate::FLAG != 0 {
        if let Some((at, a)) = super::xstate::get(pctx as u64, CONTEXT_SIZE as usize, fpu, &mut |a, b| c.read(a as u32, b)) {
            c.write(at as u32, &a);
        }
    }
    let mut part = |flag: u32, from: usize, to: usize| {
        if want & flag != 0 {
            b[from..to].copy_from_slice(&full[from..to]);
        }
    };
    part(ctx::FLOATING_POINT, ctx::FLOAT, ctx::GS as usize);
    part(ctx::SEGMENTS, ctx::GS as usize, ctx::EDI as usize);
    part(ctx::INTEGER, ctx::EDI as usize, ctx::EBP as usize);
    part(ctx::CONTROL, ctx::EBP as usize, ctx::FX);
    part(ctx::EXTENDED, ctx::FX, CONTEXT_SIZE as usize);
    if c.write(pctx, &b[..n]) { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W32FileId(hf, pid): what file a handle is of, for
/// GetFileInformationByHandle: its drive (0 = A:) and 64 bits that are
/// the same for every open of the file (made from its path, as rs2's
/// file systems have no common number).
pub fn file_id(c: &mut Ctx) -> u32 {
    let (hf, p) = (c.arg(0), c.arg(1));
    let h = c.process.handles.lock().get(hf as usize).cloned().flatten();
    let Some(crate::fs::Handle::File(f)) = h else { return super::err::INVALID_HANDLE };
    let mut id = 0xcbf2_9ce4_8422_2325u64;
    for b in f.path.rel().chars().flat_map(char::to_uppercase) {
        id = (id ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    let ok = c.write_u32(p, f.path.drive as u32) && c.write_u32(p.wrapping_add(4), id as u32) && c.write_u32(p.wrapping_add(8), (id >> 32) as u32);
    if ok { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W32PipePid(hf, fServer, pPid): the process at an end of a named
/// pipe (GetNamedPipeServerProcessId, GetNamedPipeClientProcessId).
pub fn pipe_pid(c: &mut Ctx) -> u32 {
    let h = c.process.handles.lock().get(c.arg(0) as usize).cloned().flatten();
    let Some(crate::fs::Handle::NPipe(e)) = h else { return super::err::INVALID_HANDLE };
    match e.peer(c.arg(1) != 0) {
        Some(pid) if c.write_u32(c.arg(2), pid) => 0,
        Some(_) => super::err::INVALID_ADDRESS,
        // ERROR_PIPE_NOT_CONNECTED
        None => 233,
    }
}

/// Rs2W32FilePath(hf, pBuf, cb): the full path of the file a handle is
/// of (GetFinalPathNameByHandle), or a named pipe's name (`\PIPE\...`),
/// cut off at `cb` bytes.
pub fn file_path(c: &mut Ctx) -> u32 {
    let (hf, p, cb) = (c.arg(0), c.arg(1), c.arg(2));
    let h = c.process.handles.lock().get(hf as usize).cloned().flatten();
    let path = match h {
        Some(crate::fs::Handle::File(f)) => f.path.display(),
        Some(crate::fs::Handle::NPipe(e)) => e.inst.name.clone(),
        _ => return super::err::INVALID_HANDLE,
    };
    if c.write_str_in(p, &path, cb) { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W32SuspendThread(tid, fResume, pcPrev)
pub fn suspend_thread(c: &mut Ctx) -> u32 {
    let (tid, resume, pprev) = (c.arg(0), c.arg(1) != 0, c.arg(2));
    let Some(t) = other_thread(c, tid) else { return super::err::INVALID_THREADID };
    let prev = if resume {
        let n = t.suspend.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| n.checked_sub(1)).unwrap_or(0);
        c.process.thread_waiters.wake_all();
        n
    } else {
        let n = t.suspend.fetch_add(1, Ordering::AcqRel);
        // It has stopped when this returns, as a program that looks at
        // its memory next expects.
        settle(&t);
        n
    };
    c.write_u32(pprev, prev);
    0
}

/// Rs2W32Unhandled(pRecord, pContext)
pub fn unhandled(c: &mut Ctx) -> u32 {
    let (prec, pctx) = (c.arg(0), c.arg(1));
    let code = c.read_u32(prec).unwrap_or(status::ACCESS_VIOLATION);
    let mut b = alloc::vec![0u8; CONTEXT_SIZE as usize];
    if c.read(pctx, &mut b) {
        load_context(&b, c.f);
    }
    if super::tracing() {
        crate::trace!("    win32 exception {code:x} unhandled at {:x}", c.f.rip);
    }
    let (p, t) = (c.process.clone(), c.thread.clone());
    default_action(c.f, &p, &t, os2_code(code));
    c.no_return = true;
    0
}

/// Rs2W32DebugRaise(pRecord)
pub fn debug_raise(c: &mut Ctx) -> u32 {
    let (p, t) = (c.process.clone(), c.thread.clone());
    super::debug::software_exception(c.f, &p, &t, c.arg(0)) as u32
}

/// The PE modules a process uses, dependencies first.
pub fn modules(p: &Process) -> Vec<Arc<Module>> {
    fn walk(m: &Arc<Module>, out: &mut Vec<Arc<Module>>, seen: &mut alloc::collections::BTreeSet<u16>) {
        if !seen.insert(m.hmte) {
            return;
        }
        for d in m.deps() {
            walk(&d, out, seen);
        }
        if matches!(m.format, Format::Pe | Format::Pe64) {
            out.push(m.clone());
        }
    }
    let mut out = Vec::new();
    let mut seen = alloc::collections::BTreeSet::new();
    walk(&p.exe(), &mut out, &mut seen);
    let loaded: Vec<Arc<Module>> = p.loaded.lock().iter().map(|(m, _)| m.clone()).collect();
    for m in &loaded {
        walk(m, &mut out, &mut seen);
    }
    out
}

/// Rs2W32Modules(pBuf, cMax)
pub fn query_modules(c: &mut Ctx) -> u32 {
    let (buf, max) = (c.arg(0), c.arg(1));
    let ms = modules(&c.process);
    for (i, m) in ms.iter().take(max as usize).enumerate() {
        let base = m.objects.first().map_or(0, |o| o.base);
        c.write_u32(buf.wrapping_add(i as u32 * 8), base);
        c.write_u32(buf.wrapping_add(i as u32 * 8 + 4), m.hmte as u32);
    }
    ms.len() as u32
}

/// Rs2W32ModuleExports(hmte, pszPrefix, pBuf, cb)
pub fn module_exports(c: &mut Ctx) -> u32 {
    let (h, pfx, buf, cb) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(m) = crate::loader::by_handle(h as u16) else { return 0 };
    let prefix = if pfx == 0 { alloc::string::String::new() } else { c.read_str(pfx, 256).unwrap_or_default() };
    let mut out: Vec<u8> = Vec::new();
    for (name, &ord) in m.names.range(prefix.clone()..) {
        let Some(rest) = name.strip_prefix(prefix.as_str()) else { break };
        let Ok(t) = m.resolve_ordinal(ord as u32, 0) else { continue };
        if t.is16 || rest.is_empty() || rest.len() > 255 {
            continue;
        }
        out.extend_from_slice(&t.flat.to_le_bytes());
        out.extend_from_slice(&ord.to_le_bytes());
        out.push(rest.len() as u8);
        out.extend_from_slice(rest.as_bytes());
    }
    if out.len() <= cb as usize && !c.write(buf, &out) {
        return 0;
    }
    out.len() as u32
}

/// Rs2W32NoAccess(addr, cb), from 32- and 64-bit programs.
pub fn no_access(c: &mut Ctx) -> u32 {
    let (addr, cb) = (c.arg64(0), c.arg64(1));
    let r = match (u32::try_from(addr), u32::try_from(cb)) {
        (Ok(a), Ok(n)) => c.space().set_no_access(a, n, true),
        (Ok(_), Err(_)) => return super::err::INVALID_ADDRESS,
        _ => c.space().protect64(addr & !0xfff, cb + (addr & 0xfff), 0),
    };
    r.map_or_else(|e| e.code(), |()| 0)
}

/// Rs2W32AllocAt(addr, cb, fl)
pub fn alloc_at(c: &mut Ctx) -> u32 {
    let (addr, size, flags) = (c.arg(0), c.arg(1), c.arg(2));
    if addr % vm::TILE != 0 || addr < vm::ARENA_START || size == 0 {
        return super::err::INVALID_ADDRESS;
    }
    let flags = flags & (vm::pag::READ | vm::pag::WRITE | vm::pag::EXECUTE | vm::pag::GUARD | vm::pag::COMMIT);
    let r = c.space().alloc(size, flags, vm::SegKind::Data, Some(addr));
    match r {
        Ok(_) => 0,
        Err(_) => super::err::INVALID_ADDRESS,
    }
}

/// The stack of a Win32 thread grew down to the page at `page`: its TEB's
/// StackLimit follows (C runtimes' stack probes compare with it).
pub fn stack_grew(p: &Process, t: &Thread, page: u32) {
    if !is_w32(p) {
        return;
    }
    let tib = t.tib();
    let mut s = p.space.lock();
    let mut b = [0u8; 4];
    if s.read_bytes(tib + teb::STACK_LIMIT, &mut b) {
        let limit = u32::from_le_bytes(b);
        let page = page & !(vm::PAGE - 1);
        if page < limit && page + 0x1000_0000 > limit {
            s.poke_bytes(tib + teb::STACK_LIMIT, &page.to_le_bytes());
        }
    }
}

/// Rs2W32ProcessMemory(pid, addr, pBuf, cb, fWrite, pcbDone): another
/// process's memory, a page at a time through a kernel buffer (its space
/// and the caller's are never locked together).
pub fn process_memory(c: &mut Ctx) -> u32 {
    let (pid, addr, buf, cb, write, pdone) = (c.arg(0), c.arg64(1), c.uptr(2), c.arg(3), c.arg(4) != 0, c.arg(5));
    let Some(p) = crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) else {
        return super::err::INVALID_PROCID;
    };
    let mut done = 0u32;
    let mut page = [0u8; vm::PAGE as usize];
    let mut ok = true;
    while done < cb {
        let at = addr.wrapping_add(done as u64);
        let n = (vm::PAGE - (at as u32 & (vm::PAGE - 1))).min(cb - done) as usize;
        let chunk = &mut page[..n];
        if write {
            if !c.uread(buf.wrapping_add(done as u64), chunk) {
                return super::err::INVALID_ADDRESS;
            }
            // (A page above 4 GB: as its protection allows.)
            let mut sp = p.space.lock();
            let put = if at > u32::MAX as u64 { sp.write_bytes64(at, chunk) } else { sp.debug_write(at as u32, chunk) };
            drop(sp);
            if !put {
                ok = false;
                break;
            }
        } else {
            if !p.space.lock().read_bytes64(at, chunk) {
                ok = false;
                break;
            }
            if !c.uwrite(buf.wrapping_add(done as u64), chunk) {
                return super::err::INVALID_ADDRESS;
            }
        }
        done += n as u32;
    }
    if pdone != 0 {
        c.write_u32(pdone, done);
    }
    if ok { 0 } else { 299 }
}

/// Rs2W32PatchCode(addr, cb, fWrite).
pub fn patch_code(c: &mut Ctx) -> u32 {
    let (addr, size, write) = (c.arg(0), c.arg(1), c.arg(2) != 0);
    if c.space().patch_code(addr, size, Some(write)) { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W32KillProcess(pid, code): DosKillProcess only ends a program's
/// own children.
pub fn kill_process(c: &mut Ctx) -> u32 {
    let (pid, code) = (c.arg(0), c.arg(1));
    let Some(p) = crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) else {
        return super::err::INVALID_PROCID;
    };
    if !is_windows(&p) {
        return super::err::NOT_DESCENDANT;
    }
    p.exit(0, code); // TC_EXIT
    0
}

/// Rs2W32PostSem(pid, hev).
pub fn post_sem(c: &mut Ctx) -> u32 {
    let (pid, hev) = (c.arg(0), c.arg(1));
    match crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) {
        Some(p) if is_windows(&p) => {
            super::sem::post_event_handle(pid, hev);
            0
        }
        Some(_) => super::err::NOT_DESCENDANT,
        None => super::err::INVALID_PROCID,
    }
}

/// Rs2W32Stacks(pid): each thread's user registers, and the addresses on
/// its stack that follow a call instruction, with their modules.
pub fn stacks(c: &mut Ctx) -> u32 {
    let Some(p) = crate::task::process::by_pid(c.arg(0)) else { return super::err::INVALID_PROCID };
    let mut map: Vec<(u32, u32, alloc::string::String)> = Vec::new();
    let mut seen = alloc::collections::BTreeSet::new();
    let mut todo = alloc::vec![p.exe()];
    todo.extend(p.loaded.lock().iter().map(|(m, _)| m.clone()));
    while let Some(m) = todo.pop() {
        if !seen.insert(m.hmte) {
            continue;
        }
        for o in &m.objects {
            map.push((o.base, o.size, m.name.clone()));
        }
        todo.extend(m.deps());
    }
    map.sort();
    let name = |a: u32| {
        let i = map.partition_point(|m| m.0 <= a);
        map[..i].last().filter(|m| a - m.0 < m.1).map_or("", |m| m.2.as_str())
    };
    let threads: Vec<Arc<Thread>> = p.threads.lock().iter().filter(|t| t.state() != State::Dead).cloned().collect();
    for t in threads {
        let f = *t.user_frame();
        crate::trace!("thread {} {:?} at {:X} {} ebp {:X} esp {:X}", t.tid, t.state(), f.rip, name(f.rip as u32), f.rbp, f.rsp);
        let mut line = alloc::string::String::new();
        let mut n = 0;
        for i in 0..0x800u32 {
            let mut b = [0u8; 4];
            let mut sp = p.space.lock();
            if !sp.read_bytes(f.rsp as u32 + i * 4, &mut b) {
                break;
            }
            let v = u32::from_le_bytes(b);
            let mut k = [0u8; 7];
            if !(0x1_0000..0xc000_0000).contains(&v) || !sp.read_bytes(v - 7, &mut k) {
                continue;
            }
            drop(sp);
            let call = k[2] == 0xe8 || [2usize, 3, 6, 7].iter().any(|&d| k[7 - d] == 0xff && k[8 - d] >> 3 & 7 == 2);
            if !call {
                continue;
            }
            line.push_str(&alloc::format!(" {v:X} {}", name(v)));
            n += 1;
            if n % 12 == 0 {
                crate::trace!("  {line}");
                line.clear();
            }
            if n == 96 {
                break;
            }
        }
        crate::trace!("  {line}");
    }
    0
}

/// Rs2W32AllocMemEx(pid, addr, cb, fl, pBase).
pub fn alloc_mem_ex(c: &mut Ctx) -> u32 {
    let (pid, addr, size, flags, pbase) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    let Some(p) = crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) else {
        return super::err::INVALID_PROCID;
    };
    if size == 0 {
        return if p.space.lock().free(addr).is_ok() { 0 } else { super::err::INVALID_ADDRESS };
    }
    if addr != 0 && (addr % vm::TILE != 0 || addr < vm::ARENA_START) {
        return super::err::INVALID_ADDRESS;
    }
    let flags = flags & (vm::pag::READ | vm::pag::WRITE | vm::pag::EXECUTE | vm::pag::GUARD | vm::pag::COMMIT);
    let r = p.space.lock().alloc(size, flags, vm::SegKind::Data, (addr != 0).then_some(addr));
    match r {
        Ok(base) => {
            c.write_u32(pbase, base);
            0
        }
        Err(_) => super::err::INVALID_ADDRESS,
    }
}

/// Rs2MemBase(pid, addr), RS2API 739: where the memory object starts that
/// `addr` is in, in a process (0: the caller); 0 if there is none.
/// DosQueryMem only tells whether an address is that (PAG_BASE): VirtualQuery
/// asked it for every page of a 260 MB DLL on the way down.
pub fn mem_base(c: &mut Ctx) -> u32 {
    let (pid, addr) = (c.arg(0), c.arg(1));
    if pid == 0 {
        return c.space().region(addr).map_or(0, |r| r.base);
    }
    let Some(p) = crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) else { return 0 };
    let base = p.space.lock().region(addr).map_or(0, |r| r.base);
    base
}

/// Rs2W32QueryMemEx(pid, addr, pcb, pFlag): DosQueryMem in another
/// process.
pub fn query_mem_ex(c: &mut Ctx) -> u32 {
    let (pid, addr, pcb, pflag) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(p) = crate::task::process::by_pid(pid).filter(|p| p.exit_info().is_none()) else {
        return super::err::INVALID_PROCID;
    };
    let Some(want) = c.read_u32(pcb) else { return super::err::INVALID_PARAMETER };
    let res = p.space.lock().query(addr, want);
    match res {
        Some((size, flags)) => {
            c.write_u32(pcb, size);
            c.write_u32(pflag, flags);
            0
        }
        None => super::err::INVALID_ADDRESS,
    }
}
