//! Kernel support for 64-bit Windows programs (docs/WIN64.md): what
//! api/win32.rs is for 32-bit ones.
//!
//! **Exceptions**: a CPU exception goes to the 64-bit W32NTDLL's dispatcher
//! with an EXCEPTION_RECORD and a CONTEXT in Windows' x64 layouts on the
//! thread's stack. The dispatcher finds the frames' handlers by unwinding
//! (`.pdata`), and resumes with `Rs2W64Continue` or gives up with
//! `Rs2W64Unhandled`.
//!
//! | Ordinal (RS2API) | Call (System V) |
//! |---------|------|
//! | 448 | `Rs2W64Init(pfnDispatcher)`: the dispatcher, called as Windows' x64 code with RCX = PEXCEPTION_RECORD, RDX = PCONTEXT |
//! | 449 | `Rs2W64Continue(PCONTEXT)`: resume the thread in that context (NtContinue) |
//! | 450 | `Rs2W64Unhandled(PEXCEPTION_RECORD, PCONTEXT)`: nobody handled it: the default action |
//! | 460 | `Rs2W64Reserve(void **ppv, void *addr, SIZE_T cb, ULONG fl)`: memory above 4 GB, of any size, reserved or committed (PAG_ flags), at `addr` (64 KB aligned; ERROR_INVALID_ADDRESS if that is not free) or where there is room (0), for VirtualAlloc |
//! | 461 | `Rs2W64QueryMem(void *addr, ULONG64 *pInfo)`: above 4 GB: the bytes from `addr` on with the same attributes, these (PAG_ flags), the base of the object they are in, and the attributes there, for VirtualQuery |

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::exceptions::default_action;
use super::win32::{live_fpu, os2_code, status, user_sel};
use super::Ctx;
use crate::arch::gdt::{TIB_SEL, USER_CS, USER_CS64, USER_DS};
use crate::arch::idt::TrapFrame;
use crate::task::process::{teb64, Process};
use crate::task::thread::{FpuState, Thread, ThreadFpu};
use crate::vm;

const RECORD_SIZE: usize = 0x98;
const CONTEXT_SIZE: usize = 0x4d0;

/// CONTEXT (x64): field offsets and flags.
mod ctx {
    pub const FLAGS: usize = 0x30;
    pub const MXCSR: usize = 0x34;
    /// CS, DS, ES, FS, GS, SS: 16 bits each.
    pub const SEGMENTS: usize = 0x38;
    pub const EFLAGS: usize = 0x44;
    /// RAX RCX RDX RBX RSP RBP RSI RDI R8-R15, RIP.
    pub const REGS: usize = 0x78;
    pub const RSP: usize = REGS + 4 * 8;
    pub const RIP: usize = 0xf8;
    /// FXSAVE's 512 bytes.
    pub const FX: usize = 0x100;

    pub const AMD64: u32 = 0x10_0000;
    pub const CONTROL: u32 = 1;
    pub const INTEGER: u32 = 2;
    pub const HAS_SEGMENTS: u32 = 4;
    pub const FLOATING_POINT: u32 = 8;
}

fn put(b: &mut [u8], o: usize, v: &[u8]) {
    b[o..o + v.len()].copy_from_slice(v);
}

fn get32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn get64(b: &[u8], o: usize) -> u64 {
    get32(b, o) as u64 | (get32(b, o + 4) as u64) << 32
}

/// The integer registers in CONTEXT's order.
fn regs(f: &mut TrapFrame) -> [&mut u64; 16] {
    [
        &mut f.rax, &mut f.rcx, &mut f.rdx, &mut f.rbx, &mut f.rsp, &mut f.rbp, &mut f.rsi, &mut f.rdi,
        &mut f.r8, &mut f.r9, &mut f.r10, &mut f.r11, &mut f.r12, &mut f.r13, &mut f.r14, &mut f.r15,
    ]
}

/// Rs2W64Reserve(ppv, addr, cb, fl)
pub fn reserve(c: &mut Ctx) -> u32 {
    if c.process.w64.load(Ordering::Relaxed) == 0 {
        return super::err::NOT_SUPPORTED;
    }
    let (ppv, addr, cb, flags) = (c.uptr(0), c.arg64(1), c.arg64(2), c.arg(3));
    let r = c.space().reserve64(addr, cb, flags);
    match r {
        Ok(at) if c.uwrite(ppv, &at.to_le_bytes()) => 0,
        Ok(at) => {
            let _ = c.space().free64(at);
            super::err::INVALID_ADDRESS
        }
        Err(e) => e.code(),
    }
}

/// Rs2W64QueryMem(addr, pInfo)
pub fn query_mem(c: &mut Ctx) -> u32 {
    let (addr, p) = (c.arg64(0), c.uptr(1));
    let r = {
        let sp = c.space();
        sp.query64(addr, u64::MAX).map(|(n, f)| {
            let base = sp.base64(addr).unwrap_or(0);
            [n, f as u64, base, sp.query64(base, 0).map_or(0, |(_, f)| f as u64)]
        })
    };
    let Some(v) = r else { return super::err::INVALID_ADDRESS };
    let mut b = [0u8; 32];
    for (d, v) in b.chunks_exact_mut(8).zip(v) {
        d.copy_from_slice(&v.to_le_bytes());
    }
    if c.uwrite(p, &b) { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W64Init(pfnDispatcher)
pub fn init(c: &mut Ctx) -> u32 {
    if c.process.w64.load(Ordering::Relaxed) == 0 {
        return super::err::NOT_SUPPORTED;
    }
    c.process.w32_dispatch.store(c.arg(0), Ordering::Relaxed);
    0
}

/// The NT code and parameters of a CPU exception.
fn translate(f: &TrapFrame) -> (u32, Vec<u64>) {
    let (code, info) = super::win32::translate(f);
    match f.vector {
        // The whole address.
        14 => (code, alloc::vec![info[0] as u64, crate::task::fault_addr()]),
        _ if code == status::ACCESS_VIOLATION => (code, alloc::vec![0, u64::MAX]),
        _ => (code, info.into_iter().map(u64::from).collect()),
    }
}

/// A CPU exception in 64-bit code of a Win64 process: to W32NTDLL's
/// dispatcher. False if this is no such process, or it has none yet.
pub fn deliver(f: &mut TrapFrame, p: &Arc<Process>) -> bool {
    let dispatcher = p.w32_dispatch.load(Ordering::Relaxed);
    if p.w64.load(Ordering::Relaxed) == 0 || f.cs as u16 != USER_CS64 {
        return false;
    }
    let (code, info) = translate(f);
    if super::debug::connected(p) {
        return debugged(f, p, code, info);
    }
    if dispatcher == 0 {
        return false;
    }
    deliver_code(f, p, code, info)
}

/// Pages a Win64 stack keeps for its STACK_OVERFLOW handlers, as
/// win32.rs's (with x64's CONTEXTs and the unwinder's frames).
const STACK_RESERVE_PAGES: u32 = 8;

/// A guard page fault at `addr` in 64-bit code: true if it was at the end
/// of the thread's stack and STACK_OVERFLOW was raised.
pub fn stack_overflow(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>, addr: u32, write: bool) -> bool {
    if p.w64.load(Ordering::Relaxed) == 0 || f.cs as u16 != USER_CS64 {
        return false;
    }
    let page = addr & !(vm::PAGE - 1);
    let low = {
        let mut s = p.space.lock();
        let Some(base) = s.region(page).map(|r| r.base) else { return false };
        // Only the thread's own stack.
        let rsp = f.rsp as u32;
        if s.region(rsp).map(|r| r.base) != Some(base) && s.region(rsp.wrapping_add(16)).map(|r| r.base) != Some(base) {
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
        low.min(page)
    };
    stack_grew(p, t, low);
    debugged(f, p, status::STACK_OVERFLOW, alloc::vec![write as u64, addr as u64])
}

/// An EXCEPTION_RECORD.
fn make_record(code: u32, rip: u64, info: &[u64]) -> Vec<u8> {
    let mut r = alloc::vec![0u8; RECORD_SIZE];
    put(&mut r, 0, &code.to_le_bytes());
    put(&mut r, 16, &rip.to_le_bytes());
    put(&mut r, 24, &(info.len() as u32).to_le_bytes());
    for (i, v) in info.iter().take(15).enumerate() {
        put(&mut r, 32 + i * 8, &v.to_le_bytes());
    }
    r
}

/// An exception's first chance for a debugger, with its record on the
/// thread's stack; then the dispatcher's, unless the debugger handled it.
fn debugged(f: &mut TrapFrame, p: &Arc<Process>, code: u32, info: Vec<u64>) -> bool {
    if super::debug::connected(p) {
        let record = (f.rsp.wrapping_sub(256) & !15).wrapping_sub(RECORD_SIZE as u64) & !15;
        let rip = if f.vector == 3 { f.rip.wrapping_sub(1) } else { f.rip };
        let ok = p.space.lock().write_bytes64(record, &make_record(code, rip, &info));
        if ok && super::debug::nt_exception(f, p, &crate::task::sched::current(), record as u32, false) {
            return true;
        }
    }
    deliver_code(f, p, code, info)
}

/// Hand an exception with this NT code to W32NTDLL's dispatcher.
fn deliver_code(f: &mut TrapFrame, p: &Arc<Process>, code: u32, info: Vec<u64>) -> bool {
    let dispatcher = p.w32_dispatch.load(Ordering::Relaxed);
    if dispatcher == 0 {
        return false;
    }
    let mut cf = *f;
    if f.vector == 3 {
        // The breakpoint's address.
        cf.rip = cf.rip.wrapping_sub(1);
    }
    if f.vector == 1 {
        cf.rflags &= !0x100;
    }
    if super::tracing() {
        crate::trace!("    win64 exception {code:x} {info:x?} at {:x} rsp {:x}", cf.rip, f.rsp);
    }
    // Below the red zone of rs2's own (System V) code.
    let context = (f.rsp.wrapping_sub(256) & !15).wrapping_sub((CONTEXT_SIZE + super::xstate::room()) as u64);
    let record = context.wrapping_sub(RECORD_SIZE as u64) & !15;
    let r = make_record(code, cf.rip, &info);
    let mut cx = save_context(&mut cf, &live_fpu());
    let ext = super::xstate::save(context, CONTEXT_SIZE);
    if !ext.is_empty() {
        let flags = get32(&cx, ctx::FLAGS) | super::xstate::FLAG;
        put(&mut cx, ctx::FLAGS, &flags.to_le_bytes());
        cx.extend_from_slice(&ext);
    }
    // As if called: a return address (none) and room for four arguments.
    let sp = record.wrapping_sub(0x28);
    {
        let mut s = p.space.lock();
        if !(s.write_bytes64(record, &r) && s.write_bytes64(context, &cx) && s.write_bytes64(sp, &[0; 8])) {
            // No stack left for the records: the default action.
            return false;
        }
    }
    // GS stays: it is the TEB's.
    *f = TrapFrame {
        rip: dispatcher as u64,
        rsp: sp,
        rcx: record,
        rdx: context,
        cs: USER_CS64 as u64,
        ss: USER_DS as u64,
        ds: USER_DS as u64,
        es: USER_DS as u64,
        fs: TIB_SEL as u64,
        rflags: 0x202,
        ..*f
    };
    true
}

/// A CONTEXT from the registers in `f` and the FPU's live ones.
fn save_context(f: &mut TrapFrame, fx: &FpuState) -> Vec<u8> {
    let mut b = alloc::vec![0u8; CONTEXT_SIZE];
    let flags = ctx::AMD64 | ctx::CONTROL | ctx::INTEGER | ctx::HAS_SEGMENTS | ctx::FLOATING_POINT;
    put(&mut b, ctx::FLAGS, &flags.to_le_bytes());
    for (i, v) in [f.cs, f.ds, f.es, f.fs, f.gs, f.ss].into_iter().enumerate() {
        put(&mut b, ctx::SEGMENTS + i * 2, &(v as u16).to_le_bytes());
    }
    put(&mut b, ctx::EFLAGS, &(f.rflags as u32).to_le_bytes());
    put(&mut b, ctx::RIP, &f.rip.to_le_bytes());
    for (i, v) in regs(f).into_iter().enumerate() {
        put(&mut b, ctx::REGS + i * 8, &v.to_le_bytes());
    }
    put(&mut b, ctx::FX, &fx.0);
    put(&mut b, ctx::MXCSR, &fx.0[24..28]);
    b
}

/// Load a CONTEXT into a trap frame and the FPU, the parts its flags name.
pub fn load_registers(b: &[u8], f: &mut TrapFrame) {
    let flags = get32(b, ctx::FLAGS);
    let old = *f;
    if flags & ctx::INTEGER != 0 {
        for (i, r) in regs(f).into_iter().enumerate() {
            *r = get64(b, ctx::REGS + i * 8);
        }
        f.rsp = old.rsp;
    }
    if flags & ctx::CONTROL != 0 {
        f.rip = get64(b, ctx::RIP);
        f.rsp = get64(b, ctx::RSP);
        // User code may not set IOPL, VM or other system flags; TF and RF
        // it may.
        let fl = get32(b, ctx::EFLAGS) as u64;
        f.rflags = (old.rflags & !0x1_0dd5) | (fl & 0x1_0dd5) | 0x202;
        // A thread stopped in 32-bit code (PM's, called through a thunk)
        // goes on in it with the context it was found with.
        let cs = u16::from_le_bytes([b[ctx::SEGMENTS], b[ctx::SEGMENTS + 1]]);
        if cs == USER_CS64 || (cs as u64 != old.cs && cs != USER_CS) {
            f.cs = USER_CS64 as u64;
            f.ss = USER_DS as u64;
        } else if cs as u64 != old.cs {
            f.cs = USER_CS as u64;
            f.ss = USER_DS as u64;
        }
    }
    if flags & ctx::HAS_SEGMENTS != 0 {
        let seg = |i: usize| u16::from_le_bytes([b[ctx::SEGMENTS + i * 2], b[ctx::SEGMENTS + i * 2 + 1]]) as u32;
        f.ds = user_sel(seg(1), USER_DS);
        f.es = user_sel(seg(2), USER_DS);
        f.fs = user_sel(seg(3), TIB_SEL);
        // (GS is the TEB's, whatever a program made up.)
    }
}

fn load_float(b: &[u8], fx: &mut FpuState) {
    fx.0.copy_from_slice(&b[ctx::FX..ctx::FX + 512]);
    // Reserved MXCSR bits make FXRSTOR fault.
    fx.0[26] = 0;
    fx.0[27] = 0;
}

/// A CONTEXT into the running thread.
fn load_context(b: &[u8], f: &mut TrapFrame) {
    load_registers(b, f);
    if get32(b, ctx::FLAGS) & ctx::FLOATING_POINT != 0 {
        let mut fx = live_fpu();
        load_float(b, &mut fx);
        unsafe { core::arch::asm!("fxrstor64 [{}]", in(reg) fx.0.as_ptr(), options(nostack)) };
    }
}

/// Get/SetThreadContext for another thread of the process
/// (Rs2W32ThreadContext).
pub fn thread_context(c: &mut Ctx, tid: u32, pctx: u64, set: bool) -> u32 {
    let Some(t) = super::win32::other_thread(c, tid).filter(|t| !alloc::sync::Arc::ptr_eq(t, &c.thread)) else {
        return super::err::INVALID_THREADID;
    };
    if !super::win32::settle(&t) {
        return super::err::TIMEOUT;
    }
    // (It is suspended and off its CPU.)
    let fpu = unsafe { &mut *t.fpu.get() };
    if set {
        let Some((b, _)) = context_in(c, pctx, fpu) else { return super::err::INVALID_ADDRESS };
        load_registers(&b, t.user_frame());
        t.fpu_cpu.store(0, Ordering::Relaxed);
        return 0;
    }
    let mut f = *t.user_frame();
    context_out(c, pctx, &mut f, fpu)
}

/// The caller's CONTEXT at `pctx`, its floating point parts into `fpu`
/// (true if it has any).
pub fn context_in(c: &mut Ctx, pctx: u64, fpu: &mut ThreadFpu) -> Option<(Vec<u8>, bool)> {
    let mut b = alloc::vec![0u8; CONTEXT_SIZE];
    if !c.uread(pctx, &mut b) {
        return None;
    }
    let flags = get32(&b, ctx::FLAGS);
    if flags & ctx::FLOATING_POINT != 0 {
        load_float(&b, &mut fpu.fx);
        fpu.set_used(3);
    }
    if flags & super::xstate::FLAG != 0 {
        super::xstate::set(pctx, CONTEXT_SIZE, fpu, &mut |a, b| c.uread(a, b));
    }
    Some((b, flags & (ctx::FLOATING_POINT | super::xstate::FLAG) != 0))
}

/// Registers into the caller's CONTEXT at `pctx`, whose flags stay.
pub fn context_out(c: &mut Ctx, pctx: u64, f: &mut TrapFrame, fpu: &ThreadFpu) -> u32 {
    let mut b = [0u8; 4];
    if !c.uread(pctx + ctx::FLAGS as u64, &mut b) {
        return super::err::INVALID_ADDRESS;
    }
    let mut full = save_context(f, &fpu.fx);
    let want = u32::from_le_bytes(b);
    if want & super::xstate::FLAG != 0 {
        if let Some((at, a)) = super::xstate::get(pctx, CONTEXT_SIZE, fpu, &mut |a, b| c.uread(a, b)) {
            c.uwrite(at, &a);
        }
    }
    full[ctx::FLAGS..ctx::FLAGS + 4].copy_from_slice(&b);
    if c.uwrite(pctx, &full) { 0 } else { super::err::INVALID_ADDRESS }
}

/// Rs2W64Continue(pContext)
pub fn cont(c: &mut Ctx) -> u32 {
    let mut b = alloc::vec![0u8; CONTEXT_SIZE];
    let at = c.uptr(0);
    if !c.uread(at, &mut b) {
        return super::err::INVALID_ADDRESS;
    }
    load_context(&b, c.f);
    if get32(&b, ctx::FLAGS) & super::xstate::FLAG != 0 {
        super::xstate::load(at, CONTEXT_SIZE, &mut |a, b| c.uread(a, b));
    }
    c.no_return = true;
    0
}

/// Rs2IsWin64Process(): 1 in a Win64 process (REGISTRY.DLL's views).
pub fn is_win64(c: &mut Ctx) -> u32 {
    (c.process.w64.load(Ordering::Relaxed) != 0) as u32
}

/// Rs2W64Unhandled(pRecord, pContext)
pub fn unhandled(c: &mut Ctx) -> u32 {
    let record = c.arg(0);
    let mut code = [0u8; 4];
    c.uread(c.uptr(0), &mut code);
    let code = u32::from_le_bytes(code);
    let mut b = alloc::vec![0u8; CONTEXT_SIZE];
    if c.uread(c.uptr(1), &mut b) {
        load_context(&b, c.f);
    }
    let (p, t) = (c.process.clone(), c.thread.clone());
    // A debugger's last chance.
    if !super::debug::nt_exception(c.f, &p, &t, record, true) {
        default_action(c.f, &p, &t, os2_code(code));
    }
    c.no_return = true;
    0
}

/// As `stack_grew`, for a stack above 4 GB, which the thread gave itself
/// (Cygwin's first thread; fork copies it from the StackLimit up): `page` of
/// the memory `range` is in use now.
pub fn stack_grew64(s: &mut vm::AddressSpace, p: &Process, t: &Thread, page: u64, range: core::ops::Range<u64>) {
    let w64 = p.w64.load(Ordering::Relaxed);
    if w64 == 0 {
        return;
    }
    let teb = crate::task::process::teb64(w64, t.tid);
    let (mut top, mut low) = ([0u8; 8], [0u8; 8]);
    if s.read_bytes(teb + teb64::STACK_BASE, &mut top) && s.read_bytes(teb + teb64::STACK_LIMIT, &mut low) {
        let (top, low) = (u64::from_le_bytes(top), u64::from_le_bytes(low));
        if range.start <= page && page < low && low <= top && top <= range.end {
            s.poke_bytes(teb + teb64::STACK_LIMIT, &page.to_le_bytes());
        }
    }
}

/// The stack of a Win64 thread grew down to the page at `addr`: its TEB's
/// StackLimit follows, which stack probes compare with.
pub fn stack_grew(p: &Process, t: &Thread, addr: u32) {
    let w64 = p.w64.load(Ordering::Relaxed);
    let (lo, hi) = (t.stack_base.load(Ordering::Relaxed), t.stack_top.load(Ordering::Relaxed));
    // (A program's first thread has its first StackLimit in `stack_base`.)
    if w64 == 0 || addr >= hi || (addr < lo && lo - addr > 0x1000_0000) {
        return;
    }
    let at = crate::task::process::teb64(w64, t.tid) + teb64::STACK_LIMIT;
    let page = (addr & !(vm::PAGE - 1)) as u64;
    let mut s = p.space.lock();
    let mut b = [0u8; 8];
    if s.read_bytes(at, &mut b) && page < u64::from_le_bytes(b) {
        s.poke_bytes(at, &page.to_le_bytes());
    }
}
