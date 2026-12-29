//! The 64-bit W32NTDLL.DLL (docs/WIN64.md): the start of a Win64 program,
//! and exceptions.
//!
//! x64 code has no chain of handlers: an exception's frames are found by
//! unwinding from where it happened with the images' function tables
//! (crates/winunwind), and a frame's handler is its function's. A second
//! pass, [`RtlUnwindEx`], calls the handlers again on the way to the frame
//! that took the exception, to clean up, and goes on there.
//!
//! Not yet: vectored handlers, an exception in a handler seen as nested, a
//! collided unwind, RtlAddFunctionTable.

#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use core::arch::naked_asm;
use core::ffi::c_void;
use core::mem::{offset_of, zeroed};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicUsize, Ordering};

use w64rt::{dos, teb};
use winunwind::{Function, Memory, Regs};

const STATUS_UNWIND: u32 = 0xC000_0027;
const NONCONTINUABLE: u32 = 1;
const UNWINDING: u32 = 2;
const EXIT_UNWIND: u32 = 4;
const TARGET_UNWIND: u32 = 0x20;
const ANY_UNWIND: u32 = 0x66;

#[repr(C)]
pub struct Record {
    code: u32,
    flags: u32,
    next: *mut Record,
    address: usize,
    count: u32,
    info: [usize; 15],
}

/// CONTEXT.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context {
    home: [u64; 6],
    flags: u32,
    mxcsr: u32,
    /// CS, DS, ES, FS, GS, SS.
    segments: [u16; 6],
    eflags: u32,
    debug: [u64; 6],
    gpr: [u64; 16],
    rip: u64,
    /// FXSAVE's: the XMM registers are at 160.
    fx: [u8; 512],
    vector: [u128; 26],
    vector_control: u64,
    debug_control: [u64; 5],
}
const _: () = assert!(size_of::<Context>() == 0x4d0);
const _: () = assert!(offset_of!(Context, gpr) == 0x78 && offset_of!(Context, rip) == 0xf8 && offset_of!(Context, fx) == 0x100);
const _: () = assert!(size_of::<Record>() == 0x98 && offset_of!(Record, info) == 0x20);

const XMM: usize = 160;

impl Context {
    fn regs(&self) -> Regs {
        let xmm = core::array::from_fn(|i| {
            let at = XMM + i * 16;
            u128::from_le_bytes(self.fx[at..at + 16].try_into().unwrap_or_default())
        });
        Regs { gpr: self.gpr, rip: self.rip, xmm }
    }
    fn set(&mut self, r: &Regs) {
        (self.gpr, self.rip) = (r.gpr, r.rip);
        for (i, v) in r.xmm.iter().enumerate() {
            let at = XMM + i * 16;
            self.fx[at..at + 16].copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// DISPATCHER_CONTEXT, what a handler learns of its frame.
#[repr(C)]
pub struct Dispatcher {
    pc: usize,
    base: usize,
    function: usize,
    frame: usize,
    target_ip: usize,
    context: *mut Context,
    handler: usize,
    data: usize,
    history: usize,
    scope: u32,
    fill: u32,
}

type Handler = unsafe extern "system" fn(*mut Record, usize, *mut Context, *mut Dispatcher) -> u32;
const CONTINUE_EXECUTION: u32 = 0;

/// The process's own memory.
struct Own;
impl Memory for Own {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        // (A stack in ruins faults here, in the dispatcher: the exception
        // that makes is dispatched from the same stack until it is used
        // up, and then the kernel ends the process.)
        if addr < 0x1_0000 || addr >= 0x7fff_ffff_0000 {
            return false;
        }
        unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, buf.as_mut_ptr(), buf.len()) };
        true
    }
}

fn u32_at(a: usize) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}

/// The optional header of the image at `base`.
fn optional(base: usize) -> usize {
    base + u32_at(base + 0x3c) as usize + 24
}

/// A data directory of an image: its address and size (0: none).
fn directory(base: usize, i: usize) -> (usize, u32) {
    let d = optional(base) + 112 + i * 8;
    match u32_at(d) {
        0 => (0, 0),
        rva => (base + rva as usize, u32_at(d + 4)),
    }
}

/// Call `f` with each PE module's base, dependencies first.
fn each_module(mut f: impl FnMut(usize)) {
    let mut m = [[0u32; 2]; 64];
    let n = unsafe { dos::Rs2W32Modules(m.as_mut_ptr(), m.len() as u32) };
    for [base, _] in m.iter().take(n as usize) {
        f(*base as usize);
    }
}

fn image_of(pc: usize) -> usize {
    let mut found = 0;
    each_module(|b| {
        if pc >= b && pc - b < u32_at(optional(b) + 56) as usize {
            found = b;
        }
    });
    found
}

/// The function table entry for `pc`: the image, the entry's address and
/// the entry.
fn function_at(pc: usize) -> Option<(usize, usize, Function)> {
    let base = image_of(pc);
    if base == 0 {
        return None;
    }
    let (table, size) = directory(base, 3);
    if table == 0 {
        return None;
    }
    let (at, f) = winunwind::lookup(&Own, table as u64, size, (pc - base) as u32)?;
    Some((base, at as usize, f))
}

/// Unwind `cx` by one frame. `d` gets the frame, and its handler if it has
/// one for `want`. None at the end of the stack.
fn step(cx: &mut Context, want: u8, d: &mut Dispatcher) -> Option<bool> {
    let pc = cx.rip as usize;
    d.pc = pc;
    let mut r = cx.regs();
    let mut handled = false;
    match function_at(pc) {
        Some((base, at, f)) => {
            let fr = winunwind::virtual_unwind(&Own, base as u64, &f, &mut r)?;
            (d.base, d.function, d.frame) = (base, at, fr.establisher as usize);
            if let Some(h) = fr.handler.filter(|h| h.flags & want != 0) {
                (d.handler, d.data) = (base + h.rva as usize, base + h.data as usize);
                handled = true;
            }
        }
        None => {
            d.frame = r.gpr[winunwind::RSP] as usize;
            winunwind::leaf(&Own, &mut r)?;
        }
    }
    let (top, limit) = (teb::read(teb::STACK_BASE), teb::read(teb::STACK_LIMIT));
    if d.frame < limit || d.frame >= top || d.frame & 7 != 0 {
        return None;
    }
    cx.set(&r);
    Some(handled)
}

/// Look for a handler that takes the exception; returns if none does.
unsafe fn dispatch(rec: *mut Record, cx: *mut Context) {
    unsafe {
        let mut at = *cx;
        let mut d: Dispatcher = zeroed();
        while at.rip != 0 {
            match step(&mut at, winunwind::EHANDLER, &mut d) {
                None => break,
                Some(false) => continue,
                Some(true) => {}
            }
            d.context = &mut at;
            d.scope = 0;
            let h: Handler = core::mem::transmute(d.handler);
            if h(rec, d.frame, cx, &mut d) == CONTINUE_EXECUTION && (*rec).flags & NONCONTINUABLE == 0 {
                dos::Rs2W64Continue(cx.cast());
            }
        }
    }
}

/// SetUnhandledExceptionFilter's.
static FILTER: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn Rs2W64SetFilter(f: usize) -> usize {
    FILTER.swap(f, Ordering::Relaxed)
}

/// An exception with its CONTEXT: does not return.
unsafe extern "system" fn exception(rec: *mut Record, cx: *mut Context) -> ! {
    unsafe {
        dispatch(rec, cx);
        let f = FILTER.load(Ordering::Relaxed);
        if f != 0 {
            let f: extern "system" fn(*const [*mut c_void; 2]) -> i32 = core::mem::transmute(f);
            match f(&[rec.cast(), cx.cast()]) {
                -1 => {
                    dos::Rs2W64Continue(cx.cast());
                }
                1 => dos::DosExit(1, (*rec).code),
                _ => {}
            }
        }
        dos::Rs2W64Unhandled(rec.cast(), cx.cast());
        dos::DosExit(1, (*rec).code)
    }
}

// Where the kernel sends a CPU exception (RCX: record, RDX: CONTEXT). An
// unwind from the handlers must get across to the interrupted code, so this
// makes a frame whose unwind codes say so: a machine frame with the RIP and
// RSP of the exception, and the registers a function keeps, as they were.
// The kernel enters with RSP = 8 modulo 16.
core::arch::global_asm!(
    ".globl rs2_w64_dispatch",
    ".def rs2_w64_dispatch; .scl 2; .type 32; .endef",
    ".seh_proc rs2_w64_dispatch",
    "rs2_w64_dispatch:",
    "push 0",
    "push qword ptr [rdx + 0x98]",
    "push 0",
    "push 0",
    "push qword ptr [rdx + 0xf8]",
    ".seh_pushframe",
    "push qword ptr [rdx + 0xa0]",
    ".seh_pushreg rbp",
    "push qword ptr [rdx + 0x90]",
    ".seh_pushreg rbx",
    "push qword ptr [rdx + 0xa8]",
    ".seh_pushreg rsi",
    "push qword ptr [rdx + 0xb0]",
    ".seh_pushreg rdi",
    "push qword ptr [rdx + 0xd8]",
    ".seh_pushreg r12",
    "push qword ptr [rdx + 0xe0]",
    ".seh_pushreg r13",
    "push qword ptr [rdx + 0xe8]",
    ".seh_pushreg r14",
    "push qword ptr [rdx + 0xf0]",
    ".seh_pushreg r15",
    "sub rsp, 0xc0",
    ".seh_stackalloc 0xc0",
    "movaps [rsp + 0x20], xmm6",
    ".seh_savexmm xmm6, 0x20",
    "movaps [rsp + 0x30], xmm7",
    ".seh_savexmm xmm7, 0x30",
    "movaps [rsp + 0x40], xmm8",
    ".seh_savexmm xmm8, 0x40",
    "movaps [rsp + 0x50], xmm9",
    ".seh_savexmm xmm9, 0x50",
    "movaps [rsp + 0x60], xmm10",
    ".seh_savexmm xmm10, 0x60",
    "movaps [rsp + 0x70], xmm11",
    ".seh_savexmm xmm11, 0x70",
    "movaps [rsp + 0x80], xmm12",
    ".seh_savexmm xmm12, 0x80",
    "movaps [rsp + 0x90], xmm13",
    ".seh_savexmm xmm13, 0x90",
    "movaps [rsp + 0xa0], xmm14",
    ".seh_savexmm xmm14, 0xa0",
    "movaps [rsp + 0xb0], xmm15",
    ".seh_savexmm xmm15, 0xb0",
    ".seh_endprologue",
    "call {exception}",
    "ud2",
    ".seh_endproc",
    exception = sym exception,
);

unsafe extern "system" {
    fn rs2_w64_dispatch();
}

/// RtlCaptureContext(ctx): the registers as they are after the return.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlCaptureContext(cx: *mut Context) {
    naked_asm!(
        "fxsave64 [rcx + 0x100]",
        "stmxcsr [rcx + 0x34]",
        "mov [rcx + 0x78], rax",
        "mov [rcx + 0x80], rcx",
        "mov [rcx + 0x88], rdx",
        "mov [rcx + 0x90], rbx",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x98], rax",
        "mov [rcx + 0xa0], rbp",
        "mov [rcx + 0xa8], rsi",
        "mov [rcx + 0xb0], rdi",
        "mov [rcx + 0xb8], r8",
        "mov [rcx + 0xc0], r9",
        "mov [rcx + 0xc8], r10",
        "mov [rcx + 0xd0], r11",
        "mov [rcx + 0xd8], r12",
        "mov [rcx + 0xe0], r13",
        "mov [rcx + 0xe8], r14",
        "mov [rcx + 0xf0], r15",
        "mov rax, [rsp]",
        "mov [rcx + 0xf8], rax",
        "pushfq",
        "pop rax",
        "mov [rcx + 0x44], eax",
        "mov [rcx + 0x38], cs",
        "mov [rcx + 0x3a], ds",
        "mov [rcx + 0x3c], es",
        "mov [rcx + 0x3e], fs",
        "mov [rcx + 0x40], gs",
        "mov [rcx + 0x42], ss",
        "mov dword ptr [rcx + 0x30], 0x10000f",
        "mov rax, [rcx + 0x78]",
        "ret",
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlRestoreContext(cx: *mut Context, _rec: *mut Record) {
    unsafe { dos::Rs2W64Continue(cx.cast()) };
}

/// RaiseException(code, flags, n, args): the exception is the caller's, so
/// going on goes on after its call.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize) {
    unsafe {
        let mut cx: Context = zeroed();
        RtlCaptureContext(&mut cx);
        let mut rec: Record = zeroed();
        (rec.code, rec.flags) = (code, flags & NONCONTINUABLE);
        if !args.is_null() {
            rec.count = n.min(15);
            for i in 0..rec.count as usize {
                rec.info[i] = *args.add(i);
            }
        }
        rec.address = RaiseException as *const () as usize;
        let mut d: Dispatcher = zeroed();
        if step(&mut cx, 0, &mut d).is_none() {
            dos::DosExit(1, code);
        }
        exception(&mut rec, &mut cx)
    }
}

/// RtlUnwindEx(target frame, target address, record, return value, room for
/// a CONTEXT, history): run the cleanups of the frames down to the target
/// frame, and go on at the target address in it.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlUnwindEx(target: usize, target_ip: usize, rec: *mut Record, value: usize, cx: *mut Context, _history: *mut c_void) {
    unsafe {
        RtlCaptureContext(cx);
        let mut own: Record = zeroed();
        own.code = STATUS_UNWIND;
        own.address = target_ip;
        let rec = if rec.is_null() { &raw mut own } else { rec };
        let base_flags = (*rec).flags & !TARGET_UNWIND | UNWINDING | if target == 0 { EXIT_UNWIND } else { 0 };
        let mut d: Dispatcher = zeroed();
        loop {
            // `cx` is the frame's own state: what its cleanups see, and in
            // the target frame what goes on.
            let mut caller = *cx;
            let Some(handled) = step(&mut caller, winunwind::UHANDLER, &mut d) else { break };
            // Past the target: it is not on this stack.
            if target != 0 && d.frame > target {
                break;
            }
            if handled {
                (*rec).flags = base_flags | if d.frame == target { TARGET_UNWIND } else { 0 };
                d.context = cx;
                d.target_ip = target_ip;
                d.scope = 0;
                let h: Handler = core::mem::transmute(d.handler);
                h(rec, d.frame, cx, &mut d);
            }
            if d.frame == target {
                (*cx).gpr[0] = value as u64;
                (*cx).rip = target_ip as u64;
                dos::Rs2W64Continue(cx.cast());
            }
            *cx = caller;
        }
        w64rt::trace(c"RtlUnwindEx: the target frame is not on the stack");
        dos::DosExit(1, (*rec).code)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlUnwind(target: usize, target_ip: usize, rec: *mut Record, value: usize) {
    unsafe {
        let mut cx: Context = zeroed();
        RtlUnwindEx(target, target_ip, rec, value, &mut cx, null_mut())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlLookupFunctionEntry(pc: usize, base: *mut usize, _history: *mut c_void) -> *const c_void {
    let f = function_at(pc);
    unsafe { *base = f.map_or_else(|| image_of(pc), |f| f.0) };
    f.map_or(null(), |f| f.1 as *const c_void)
}

/// RtlVirtualUnwind(which handler, image, pc, function, context, &handler
/// data, &frame, pointers to the saved registers): returns the handler.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlVirtualUnwind(
    want: u32,
    base: usize,
    pc: usize,
    function: *const [u32; 3],
    cx: *mut Context,
    data: *mut usize,
    frame: *mut usize,
    _pointers: *mut c_void,
) -> usize {
    unsafe {
        let [begin, end, unwind] = *function;
        let mut r = (*cx).regs();
        r.rip = pc as u64;
        let Some(fr) = winunwind::virtual_unwind(&Own, base as u64, &Function { begin, end, unwind }, &mut r) else {
            // No going on from here.
            (*cx).rip = 0;
            return 0;
        };
        (*cx).set(&r);
        *frame = fr.establisher as usize;
        match fr.handler.filter(|h| h.flags as u32 & want != 0) {
            Some(h) => {
                *data = base + h.data as usize;
                base + h.rva as usize
            }
            None => 0,
        }
    }
}

/// The handler of functions with `__try`: a table of the blocks (RVAs of
/// start, end, filter or `__finally` code, and `__except` code; 1 for a
/// filter that is always 1, 0 for no `__except`).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn __C_specific_handler(rec: *mut Record, frame: usize, cx: *mut Context, d: *mut Dispatcher) -> u32 {
    unsafe {
        let base = (*d).base;
        let pc = ((*d).pc - base) as u32;
        let count = u32_at((*d).data);
        let unwinding = (*rec).flags & ANY_UNWIND != 0;
        while (*d).scope < count {
            let e = (*d).data + 4 + (*d).scope as usize * 16;
            (*d).scope += 1;
            let [begin, end, handler, jump] = core::array::from_fn(|i| u32_at(e + i * 4));
            if pc < begin || pc >= end {
                continue;
            }
            let code = base + handler as usize;
            if !unwinding {
                if jump == 0 {
                    continue;
                }
                let verdict = if handler == 1 {
                    1
                } else {
                    let f: unsafe extern "system" fn(*const [*mut c_void; 2], usize) -> i32 = core::mem::transmute(code);
                    f(&[rec.cast(), cx.cast()], frame)
                };
                if verdict < 0 {
                    return CONTINUE_EXECUTION;
                }
                if verdict > 0 {
                    RtlUnwindEx(frame, base + jump as usize, rec, (*rec).code as usize, (*d).context, null_mut());
                }
                continue;
            }
            if (*rec).flags & TARGET_UNWIND != 0 {
                let to = ((*d).target_ip - base) as u32;
                // Going on inside this block, or at its own `__except`:
                // the blocks around it are not left.
                if (to >= begin && to < end) || (jump != 0 && jump == to) {
                    break;
                }
            }
            if jump == 0 {
                let f: unsafe extern "system" fn(u8, usize) = core::mem::transmute(code);
                f(1, frame);
            }
        }
        1
    }
}

// ---- The program's start ----

/// The program's thread-local storage directories: each module with one
/// gets an index, and the thread a copy of its block.
unsafe fn start_tls() {
    let blocks = w64rt::alloc(64 * 8) as *mut usize;
    let mut n = 0usize;
    each_module(|base| unsafe {
        let (dir, _) = directory(base, 9);
        if dir == 0 || n >= 64 {
            return;
        }
        let word = |i: usize| (dir as *const usize).add(i).read();
        let (start, end, index, zeros) = (word(0), word(1), word(2), u32_at(dir + 32) as usize);
        let size = end - start;
        let block = w64rt::alloc(size + zeros);
        core::ptr::copy_nonoverlapping(start as *const u8, block, size);
        core::ptr::write_bytes(block.add(size), 0, zeros);
        *(index as *mut u32) = n as u32;
        *blocks.add(n) = block as usize;
        n += 1;
    });
    teb::write(teb::TLS_POINTER, blocks as usize);
}

/// Call every module's TLS callbacks and DLLs' DllMain (1: the process
/// begins, 0: it ends).
unsafe fn notify(reason: u32) {
    each_module(|base| unsafe {
        type Main = unsafe extern "system" fn(usize, u32, usize) -> i32;
        let (dir, _) = directory(base, 9);
        if dir != 0 {
            let mut list = (dir as *const usize).add(3).read() as *const usize;
            while !list.is_null() && *list != 0 {
                let f: Main = core::mem::transmute(*list);
                f(base, reason, 0);
                list = list.add(1);
            }
        }
        let o = optional(base);
        let entry = u32_at(o + 16) as usize;
        let is_dll = (u32_at(o - 4) >> 16) & 0x2000 != 0;
        if is_dll && entry != 0 {
            let f: Main = core::mem::transmute(base + entry);
            f(base, reason, 1);
        }
    });
}

/// Where the kernel starts a Win64 program.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Rs2W64Start(entry: usize, _image: usize, _peb: usize) -> ! {
    unsafe {
        dos::Rs2W64Init(rs2_w64_dispatch as *const c_void);
        start_tls();
        notify(1);
        let f: unsafe extern "system" fn() -> u32 = core::mem::transmute(entry);
        let code = f();
        Rs2W64Exit(code)
    }
}

/// ExitProcess.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Rs2W64Exit(code: u32) -> ! {
    unsafe {
        notify(0);
        dos::DosExit(1, code)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_: usize, _: u32, _: usize) -> i32 {
    1
}
