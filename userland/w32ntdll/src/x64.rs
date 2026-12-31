//! The x86-64 side of W32NTDLL: the TEB behind GS, and exceptions.
//!
//! x64 code has no chain of handlers: an exception's frames are found by
//! unwinding from where it happened with the images' function tables
//! (crates/winunwind), and a frame's handler is its function's. A second
//! pass, [`RtlUnwindEx`], calls the handlers again on the way to the frame
//! that took the exception, to clean up, and goes on there.
//!
//! The kernel enters at [`Rs2W64Start`] and, for a CPU exception, at
//! `rs2_w64_dispatch` (kernel/src/api/win64.rs).
//!
//! An exception in a handler is dispatched from where it is, over the
//! frames of the first dispatch: their handlers see it again, not marked as
//! nested. An unwind inside an unwind is not joined to the first
//! (ExceptionCollidedUnwind).

use alloc::vec::Vec;
use core::arch::naked_asm;
use core::ffi::c_void;
use core::mem::{offset_of, zeroed};
use core::ptr::null_mut;

use winunwind::{Function, Memory, Regs};

use crate::*;

pub mod teb {
    pub const STACK_BASE: usize = 0x08;
    pub const STACK_LIMIT: usize = 0x10;
    pub const TLS_POINTER: usize = 0x58;
    pub const PEB: usize = 0x60;
}

/// The running thread's TEB.
#[inline]
pub fn teb() -> *mut u8 {
    let t: usize;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) t, options(nostack, readonly, preserves_flags)) };
    t as *mut u8
}

/// Call Windows code `f(a, b, c, d)`.
pub fn call(f: usize, a: usize, b: usize, c: usize, d: usize) -> usize {
    let f: unsafe extern "C" fn(usize, usize, usize, usize) -> usize = unsafe { core::mem::transmute(f) };
    unsafe { f(a, b, c, d) }
}

unsafe extern "C" {
    #[link_name = "RS2API.448"]
    fn Rs2W64Init(dispatcher: usize) -> u32;
    #[link_name = "RS2API.449"]
    pub fn Rs2W32Continue(ctx: *const Context) -> u32;
    #[link_name = "RS2API.450"]
    pub fn Rs2W32Unhandled(rec: *const ExceptionRecord, ctx: *const Context) -> u32;
    fn rs2_w64_dispatch();
    fn rs2_w64_consolidate(rec: *mut ExceptionRecord, cx: *mut Context) -> !;
}

#[repr(C)]
pub struct ExceptionPointers {
    pub record: *mut ExceptionRecord,
    pub context: *mut Context,
}

const TARGET_UNWIND: u32 = 0x20;
/// The unwind runs a function at its end (`consolidate`).
const STATUS_UNWIND_CONSOLIDATE: u32 = 0x8000_0029;
/// The unwind is longjmp's: the record has its buffer.
const STATUS_LONGJUMP: u32 = 0x8000_0026;
const ANY_UNWIND: u32 = 0x66;

#[repr(C)]
pub struct ExceptionRecord {
    pub code: u32,
    pub flags: u32,
    pub record: *mut ExceptionRecord,
    pub address: usize,
    pub nparams: u32,
    pub info: [usize; 15],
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
const _: () = assert!(size_of::<ExceptionRecord>() == 0x98 && offset_of!(ExceptionRecord, info) == 0x20);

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

type Handler = unsafe extern "stdcall" fn(*mut ExceptionRecord, usize, *mut Context, *mut Dispatcher) -> u32;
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

// ---- Function tables ----

/// Tables a program gave for code it made itself: the handle, the code's
/// range (from the image base the entries count from), and the entries or
/// the callback that finds one.
struct Table {
    id: usize,
    base: usize,
    len: usize,
    entries: usize,
    count: u32,
    callback: usize,
    context: usize,
}
static TABLES: Lock = Lock::new();
static mut DYNAMIC: Vec<Table> = Vec::new();

#[allow(static_mut_refs)]
fn dynamic<R>(f: impl FnOnce(&mut Vec<Table>) -> R) -> R {
    let _g = TABLES.lock();
    f(unsafe { &mut DYNAMIC })
}

/// RtlAddFunctionTable(entries, count, image base).
#[unsafe(no_mangle)]
pub extern "C" fn RtlAddFunctionTable(entries: usize, count: u32, base: usize) -> u8 {
    let len = (0..count as usize).map(|i| u32_at(entries + i * 12 + 4)).max().unwrap_or(0) as usize;
    dynamic(|t| t.push(Table { id: entries, base, len, entries, count, callback: 0, context: 0 }));
    1
}

/// RtlInstallFunctionTableCallback(id, base, length, callback, context, DLL).
#[unsafe(no_mangle)]
pub extern "C" fn RtlInstallFunctionTableCallback(id: usize, base: usize, len: u32, callback: usize, context: usize, _dll: usize) -> u8 {
    dynamic(|t| t.push(Table { id, base, len: len as usize, entries: 0, count: 0, callback, context }));
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn RtlDeleteFunctionTable(id: usize) -> u8 {
    dynamic(|t| match t.iter().position(|x| x.id == id) {
        Some(i) => {
            t.remove(i);
            1
        }
        None => 0,
    })
}

/// RtlPcToFileHeader(address, &base): the image an address is in.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlPcToFileHeader(pc: usize, base: *mut usize) -> usize {
    let b = Rs2W32ModuleOfAddress(pc) as usize;
    if !base.is_null() {
        unsafe { *base = b };
    }
    b
}

/// RtlImageNtHeader(base): the PE header of an image in memory
/// (GraalVM's programs find their sections with it).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlImageNtHeader(base: usize) -> usize {
    if base == 0 || base & 0xffff != 0 {
        return 0;
    }
    unsafe {
        if (base as *const u16).read() != 0x5a4d {
            return 0;
        }
        let at = ((base + 0x3c) as *const u32).read() as usize;
        if at >= 0x1000 || ((base + at) as *const u32).read_unaligned() != 0x4550 {
            return 0;
        }
        base + at
    }
}

/// RtlAddressInSectionTable(headers, base, rva): where `rva`'s data is in
/// a PE file mapped at `base` as it is on disk.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAddressInSectionTable(headers: usize, base: usize, rva: u32) -> usize {
    let s = unsafe { RtlImageRvaToSection(headers, base, rva) };
    if s == 0 {
        return 0;
    }
    let [at, raw] = [12, 20].map(|o| unsafe { ((s + o) as *const u32).read_unaligned() });
    base + (rva - at) as usize + raw as usize
}

/// RtlImageRvaToSection(headers, base, rva): the header of its section.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlImageRvaToSection(headers: usize, _base: usize, rva: u32) -> usize {
    let [n, opt] = [6, 20].map(|o| unsafe { ((headers + o) as *const u16).read_unaligned() } as usize);
    (0..n).map(|i| headers + 24 + opt + i * 40).find(|s| {
        let [at, size] = [12, 16].map(|o| unsafe { ((s + o) as *const u32).read_unaligned() });
        rva.checked_sub(at).is_some_and(|d| d < size)
    }).unwrap_or(0)
}

/// The function table entry for `pc`: the image, the entry's address and
/// the entry.
fn function_at(pc: usize) -> Option<(usize, usize, Function)> {
    let base = Rs2W32ModuleOfAddress(pc) as usize;
    if base != 0 {
        let (table, size) = unsafe { pe::dir(base as u32, 3) }?;
        let (at, f) = winunwind::lookup(&Own, base as u64 + table as u64, size, (pc - base) as u32)?;
        return Some((base, at as usize, f));
    }
    let (base, at, callback, context) = dynamic(|t| {
        let t = t.iter().find(|t| pc >= t.base && pc - t.base < t.len)?;
        let rva = (pc - t.base) as u32;
        // (In any order.)
        let at = (0..t.count as usize).map(|i| t.entries + i * 12).find(|&e| rva >= u32_at(e) && rva < u32_at(e + 4)).unwrap_or(0);
        Some((t.base, at, t.callback, t.context))
    })?;
    let at = if callback != 0 { call(callback, pc, context, 0, 0) } else { at };
    if at == 0 {
        return None;
    }
    Some((base, at, Function { begin: u32_at(at), end: u32_at(at + 4), unwind: u32_at(at + 8) }))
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
    let (top, limit) = unsafe { (teb_ptr(teb::STACK_BASE), teb_ptr(teb::STACK_LIMIT)) };
    // (The kernel grows the stack without a word where it touches it first
    // for a program: the TEB's limit can be some pages behind.)
    if d.frame < limit.saturating_sub(0x1000_0000) || d.frame >= top || d.frame & 7 != 0 {
        return None;
    }
    cx.set(&r);
    Some(handled)
}

/// Look for a handler that takes the exception; returns if none does.
unsafe fn dispatch(rec: *mut ExceptionRecord, cx: *mut Context) {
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
            if h(rec, d.frame, cx, &mut d) == CONTINUE_EXECUTION && (*rec).flags & EXCEPTION_NONCONTINUABLE == 0 {
                Rs2W32Continue(cx);
            }
        }
    }
}

/// W32EXC=1 in the environment: every exception on the serial log; =2: with
/// the calls it came from (MODULE+RVA by the modules' bases).
fn log(rec: &ExceptionRecord, cx: &Context) {
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Ordering::Relaxed) == 2 {
        let mut v: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(b"W32EXC\0".as_ptr(), &mut v) } == 0 && !v.is_null() && unsafe { *v } != b'0';
        let calls = on && unsafe { *v } == b'2';
        ON.store(on as u32 | (calls as u32) << 2, Ordering::Relaxed);
    }
    if ON.load(Ordering::Relaxed) == 0 {
        return;
    }
    let base = Rs2W32ModuleOfAddress(cx.rip as usize) as u64;
    let mut s = alloc::format!(
        "w32: exception {:08X} at {:X} ({:X}+{:X}) rsp {:X} {:X?}",
        rec.code, cx.rip, base, cx.rip - base, cx.gpr[4], &rec.info[..rec.nparams.min(15) as usize]
    );
    if ON.load(Ordering::Relaxed) & 4 != 0 {
        let mut at = *cx;
        let mut d: Dispatcher = unsafe { zeroed() };
        for _ in 0..32 {
            if unsafe { step(&mut at, 0, &mut d) }.is_none() || at.rip == 0 {
                break;
            }
            let m = Rs2W32ModuleOfAddress(at.rip as usize) as u64;
            s.push_str(&alloc::format!(" <{:X}+{:X}", m, at.rip - m));
        }
    }
    s.push('\0');
    unsafe { Rs2DebugTrace(s.as_ptr()) };
}

/// An exception with its CONTEXT: does not return.
unsafe extern "C" fn exception(rec: *mut ExceptionRecord, cx: *mut Context) -> ! {
    unsafe {
        log(&*rec, &*cx);
        if vectored(&HANDLERS, rec, cx) {
            resume(rec, cx);
        }
        dispatch(rec, cx);
        unhandled(rec, cx)
    }
}

/// The end of an unwind with STATUS_UNWIND_CONSOLIDATE: `cx` is the target
/// frame. The function the record names runs while that frame's callees
/// are still there (a C++ catch block), and says where to go on.
unsafe extern "C" fn consolidate(rec: *mut ExceptionRecord, cx: *mut Context) -> ! {
    unsafe {
        (*cx).rip = call((*rec).info[0], rec as usize, 0, 0, 0) as u64;
        Rs2W32Continue(cx);
        os2::DosExit(1, (*rec).code);
        loop {}
    }
}

// Where the kernel sends a CPU exception (RCX: record, RDX: CONTEXT). An
// unwind from the handlers must get across to the interrupted code, so this
// makes a frame whose unwind codes say so: a machine frame with the RIP and
// RSP of the exception, and the registers a function keeps, as they were.
// The kernel enters with RSP = 8 modulo 16.
macro_rules! entry_from {
    ($name:literal, $to:path) => {
        core::arch::global_asm!(
    concat!(".globl ", $name),
    concat!(".def ", $name, "; .scl 2; .type 32; .endef"),
    concat!(".seh_proc ", $name),
    concat!($name, ":"),
    // (Called, or entered by the kernel: 8 modulo 16.)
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
    exception = sym $to,
        );
    };
}
entry_from!("rs2_w64_dispatch", exception);
entry_from!("rs2_w64_consolidate", consolidate);


/// RtlCaptureContext(ctx): the registers as they are after the return.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "stdcall" fn RtlCaptureContext(cx: *mut Context) {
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
pub unsafe extern "stdcall" fn RtlRestoreContext(cx: *mut Context, _rec: *mut ExceptionRecord) {
    unsafe { Rs2W32Continue(cx) };
}

/// RaiseException(code, flags, n, args): the exception is the caller's, so
/// going on goes on after its call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Rs2W32Raise(code: u32, flags: u32, n: u32, args: *const usize) {
    unsafe {
        let mut rec: ExceptionRecord = zeroed();
        (rec.code, rec.flags) = (code, flags & EXCEPTION_NONCONTINUABLE);
        if !args.is_null() {
            rec.nparams = n.min(15);
            for i in 0..rec.nparams as usize {
                rec.info[i] = *args.add(i);
            }
        }
        // Visual C++'s delay-load helper found no such function in a
        // Windows system DLL: W32STUB's stub (as for i386).
        if code == 0xc06d_007f && rec.nparams >= 1 {
            if let Some(p) = delay_stub(rec.info[0]) {
                ((rec.info[0] + 0x38) as *mut usize).write(p);
                return;
            }
        }
        raise(&mut rec)
    }
}

/// RtlRaiseException(record): with the caller's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RtlRaiseException(rec: *mut ExceptionRecord) {
    unsafe { raise(rec) }
}

/// Raise `rec` in the caller of the exported function that calls this.
#[inline(never)]
unsafe fn raise(rec: *mut ExceptionRecord) {
    unsafe {
        let mut cx: Context = zeroed();
        RtlCaptureContext(&mut cx);
        let mut d: Dispatcher = zeroed();
        // Out of this function and the exported one, and W32KERN's
        // RaiseException, if it came from there.
        let own = Rs2W32ModuleOfAddress(cx.rip as usize);
        while Rs2W32ModuleOfAddress(cx.rip as usize) == own {
            if step(&mut cx, 0, &mut d).is_none() {
                break;
            }
        }
        (*rec).address = cx.rip as usize;
        if Rs2W32DebugRaise(rec) != 0 {
            Rs2W32Continue(&cx);
        }
        exception(rec, &mut cx)
    }
}

/// W32STUB's stub for the function a delay-load DelayLoadInfo names.
unsafe fn delay_stub(dli: usize) -> Option<usize> {
    let at = |o: usize| unsafe { ((dli + o) as *const usize).read() };
    let (dll, by_name, name) = (at(0x18), at(0x20) as u32, at(0x28));
    if by_name == 0 || dll == 0 || name == 0 {
        return None;
    }
    let text = |p: usize| unsafe { core::ffi::CStr::from_ptr(p as *const _) }.to_bytes();
    let mut full: Vec<u8> = text(dll).iter().take_while(|&&c| c != b'.').map(|c| c.to_ascii_uppercase()).collect();
    full.push(b'.');
    full.extend_from_slice(text(name));
    full.push(0);
    let (mut fail, mut h, mut p) = ([0u8; 16], 0u32, 0usize);
    let ok = unsafe { DosLoadModule(fail.as_mut_ptr(), 16, b"W32STUB\0".as_ptr(), &mut h) == 0 && DosQueryProcAddr(h, 0, full.as_ptr(), &mut p) == 0 };
    (ok && p != 0).then_some(p)
}

/// RtlUnwindEx(target frame, target address, record, return value, room for
/// a CONTEXT, history): run the cleanups of the frames down to the target
/// frame, and go on at the target address in it.
/// The end of longjmp's unwind: on with the registers in its buffer
/// (_JUMP_BUFFER: Frame, Rbx, Rsp, Rbp, Rsi, Rdi, R12 to R15, Rip, MxCsr,
/// then XMM6 to XMM15 at 0x60).
unsafe fn finish_jump(rec: *const ExceptionRecord, cx: *mut Context, value: usize, ip: usize) {
    unsafe {
        let buf = (*rec).info[0] as *const u64;
        let c = &mut *cx;
        for (i, r) in [3, 4, 5, 6, 7, 12, 13, 14, 15].into_iter().enumerate() {
            c.gpr[r] = *buf.add(1 + i);
        }
        c.gpr[0] = value as u64;
        c.rip = ip as u64;
        core::ptr::copy_nonoverlapping(buf.add(12) as *const u8, c.fx.as_mut_ptr().add(XMM + 6 * 16), 160);
        Rs2W32Continue(cx);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlUnwindEx(target: usize, target_ip: usize, rec: *mut ExceptionRecord, value: usize, cx: *mut Context, _history: *mut c_void) {
    unsafe {
        RtlCaptureContext(cx);
        let mut own: ExceptionRecord = zeroed();
        own.code = STATUS_UNWIND;
        own.address = target_ip;
        let rec = if rec.is_null() { &raw mut own } else { rec };
        let base_flags = (*rec).flags & !TARGET_UNWIND | EXCEPTION_UNWINDING | if target == 0 { EXCEPTION_EXIT_UNWIND } else { 0 };
        let jump = (*rec).code == STATUS_LONGJUMP && (*rec).nparams >= 1;
        let mut d: Dispatcher = zeroed();
        loop {
            // `cx` is the frame's own state: what its cleanups see, and in
            // the target frame what goes on.
            let mut caller = *cx;
            let Some(handled) = step(&mut caller, winunwind::UHANDLER, &mut d) else { break };
            // Past the target: it is not on this stack. (A longjmp knows
            // where to go on all the same: not every compiler's setjmp has
            // the frame's address exactly.)
            if target != 0 && d.frame > target {
                if jump {
                    finish_jump(rec, cx, value, target_ip);
                }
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
                if (*rec).code == STATUS_UNWIND_CONSOLIDATE && (*rec).nparams >= 1 {
                    rs2_w64_consolidate(rec, cx);
                }
                if jump {
                    finish_jump(rec, cx, value, target_ip);
                }
                (*cx).gpr[0] = value as u64;
                (*cx).rip = target_ip as u64;
                Rs2W32Continue(cx);
            }
            *cx = caller;
        }
        Rs2DebugTrace(c"RtlUnwindEx: the target frame is not on the stack".as_ptr().cast());
        os2::DosExit(1, (*rec).code);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlUnwind(target: usize, target_ip: usize, rec: *mut ExceptionRecord, value: usize) {
    unsafe {
        let mut cx: Context = zeroed();
        RtlUnwindEx(target, target_ip, rec, value, &mut cx, null_mut())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlLookupFunctionEntry(pc: usize, base: *mut usize, _history: *mut c_void) -> *const c_void {
    let f = function_at(pc);
    unsafe { *base = f.map_or_else(|| Rs2W32ModuleOfAddress(pc) as usize, |f| f.0) };
    f.map_or(core::ptr::null(), |f| f.1 as *const c_void)
}

/// RtlVirtualUnwind(which handler, image, pc, function, context, &handler
/// data, &frame, pointers to the saved registers): returns the handler.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlVirtualUnwind(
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
pub unsafe extern "stdcall" fn __C_specific_handler(rec: *mut ExceptionRecord, frame: usize, cx: *mut Context, d: *mut Dispatcher) -> u32 {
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
                    let f: unsafe extern "stdcall" fn(*const [*mut c_void; 2], usize) -> i32 = core::mem::transmute(code);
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
                let f: unsafe extern "stdcall" fn(u8, usize) = core::mem::transmute(code);
                f(1, frame);
            }
        }
        1
    }
}

// ---- The start of a program ----

/// Where the kernel starts a Win64 program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Rs2W64Start(entry: usize, image: usize, _peb: usize) -> ! {
    unsafe {
        Rs2W64Init(rs2_w64_dispatch as *const () as usize);
        start(entry, image as u32)
    }
}

/// The stack walk of RtlCaptureStackBackTrace.
pub fn back_trace(mut f: impl FnMut(usize) -> bool) {
    unsafe {
        let mut cx: Context = zeroed();
        RtlCaptureContext(&mut cx);
        let mut d: Dispatcher = zeroed();
        while step(&mut cx, 0, &mut d).is_some() && cx.rip != 0 && f(cx.rip as usize) {}
    }
}
