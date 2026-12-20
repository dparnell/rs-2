//! W32NTDLL.DLL: the NTDLL of rs2's Win32 layer (docs/WIN32.md).
//!
//! - **Process start.** The kernel starts a PE program at
//!   [`Rs2W32Start`], which registers the exception dispatcher, sets up the
//!   program's and its DLLs' TLS, calls each PE DLL's entry point
//!   (DllMain, DLL_PROCESS_ATTACH) in dependency order, and then the
//!   program's entry point.
//! - **Threads.** W32KERN's thread start calls [`Rs2W32ThreadAttach`]
//!   (TLS blocks, DLL_THREAD_ATTACH) and its ExitThread
//!   [`Rs2W32ThreadDetach`]; ExitProcess calls [`Rs2W32ProcessDetach`].
//!   LoadLibrary calls [`Rs2W32InitModules`] for the DLLs it brought in.
//! - **Exceptions.** The kernel hands CPU exceptions to [`dispatch`] with
//!   an EXCEPTION_RECORD and a CONTEXT (kernel/src/api/win32.rs), as NT
//!   calls KiUserExceptionDispatcher; RaiseException comes here through
//!   [`Rs2W32Raise`]. The dispatcher walks the registration records at
//!   FS:[0], calling each handler as `cdecl (record, frame, context,
//!   dispatcher context)`; ExceptionContinueExecution resumes in the
//!   context, nothing handling it ends in the unhandled filter
//!   (SetUnhandledExceptionFilter) and then the kernel's default action.
//!   RtlUnwind calls the handlers of the frames above a target with
//!   EXCEPTION_UNWINDING and takes the frames off the chain.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

mod ldr;
pub mod pe;
mod rtl;
mod security;
mod thunks;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    os2::heap::HOOK.store(busy as fn(i32) as usize, Ordering::Relaxed);
    1
}

unsafe extern "C" {
    #[link_name = "RS2API.430"]
    fn Rs2W32Init(dispatcher: u32) -> u32;
    #[link_name = "RS2API.431"]
    fn Rs2W32Continue(ctx: *const Context) -> u32;
    #[link_name = "RS2API.432"]
    fn Rs2W32Unhandled(rec: *const ExceptionRecord, ctx: *const Context) -> u32;
    #[link_name = "RS2API.433"]
    fn Rs2W32Modules(buf: *mut u32, max: u32) -> u32;
    #[link_name = "RS2API.435"]
    fn Rs2W32DebugRaise(rec: *const ExceptionRecord) -> u32;
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
    #[link_name = "DOSCALLS.227"]
    fn DosScanEnv(name: *const u8, value: *mut *const u8) -> u32;
    #[link_name = "DOSCALLS.306"]
    fn DosQueryMem(p: u32, size: *mut u32, flags: *mut u32) -> u32;
    #[link_name = "DOSCALLS.318"]
    fn DosLoadModule(fail: *mut u8, n: u32, name: *const u8, h: *mut u32) -> u32;
    #[link_name = "DOSCALLS.321"]
    fn DosQueryProcAddr(h: u32, ord: u32, name: *const u8, p: *mut u32) -> u32;
    #[link_name = "DOSCALLS.320"]
    fn DosQueryModuleName(h: u32, n: u32, name: *mut u8) -> u32;
}

/// " (NAME.DLL+offset)" for a code address in a PE module (its image
/// base and size from its headers), else nothing: the trace then says
/// which module an address is in without a debugger.
unsafe fn where_is(b: &mut alloc::vec::Vec<u8>, addr: u32) {
    let mut m = [0u32; 512];
    let n = (unsafe { Rs2W32Modules(m.as_mut_ptr(), 256) } as usize).min(256);
    let mut best = (0u32, 0u32);
    for i in 0..n {
        let (base, hmte) = (m[i * 2], m[i * 2 + 1]);
        if base <= addr && base > best.0 {
            best = (base, hmte);
        }
    }
    let (base, hmte) = best;
    if base == 0 || !unsafe { readable(base + 0x3c) } {
        return;
    }
    let pe = base + unsafe { ((base + 0x3c) as *const u32).read() };
    if !unsafe { readable(pe + 0x50) } || addr - base >= unsafe { ((pe + 0x50) as *const u32).read() } {
        return;
    }
    let mut name = [0u8; 260];
    if unsafe { DosQueryModuleName(hmte, 260, name.as_mut_ptr()) } != 0 {
        return;
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(0);
    let file = name[..len].rsplit(|&c| c == b'\\').next().unwrap_or(&[]);
    b.extend_from_slice(b" (");
    b.extend_from_slice(file);
    b.extend_from_slice(alloc::format!("+{:X})", addr - base).as_bytes());
}

/// Can 8 bytes at `p` be read (committed and readable)?
unsafe fn readable(p: u32) -> bool {
    let (mut size, mut flags) = (8u32, 0u32);
    p > 0x10000 && unsafe { DosQueryMem(p, &mut size, &mut flags) } == 0 && flags & 0x11 == 0x11 && size >= 8
}

/// W32EXC=1 in the environment: every RaiseException on the serial log
/// (W32EXC=2: a CPU exception's registers and data address too),
/// a Delphi exception (0x0EEDFADE) with its class and message (programs
/// that swallow exceptions, such as the Delphi IDE's Code Insight).
/// Is W32EXC=2 (registers too) set? (After a log_raise.)
static mut EXC_VERBOSE: u8 = 0;

unsafe fn log_raise(code: u32, eip: u32, info: &[u32; 15], n: u32, ebp: u32) {
    static mut ON: u8 = 2;
    unsafe {
        if ON == 2 {
            let mut v: *const u8 = core::ptr::null();
            ON = if DosScanEnv(b"W32EXC\0".as_ptr(), &mut v) == 0 && !v.is_null() && *v != b'0' { match *v { b'2' => 3, b'3' => 4, _ => 1 } } else { 0 };
        }
        if ON == 0 {
            return;
        }
        let mut b: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        let hex = |b: &mut alloc::vec::Vec<u8>, v: u32| {
            for i in (0..8).rev() {
                b.push(b"0123456789ABCDEF"[((v >> (i * 4)) & 15) as usize]);
            }
        };
        b.extend_from_slice(b"w32: raise ");
        hex(&mut b, code);
        b.extend_from_slice(b" at ");
        hex(&mut b, eip);
        where_is(&mut b, eip);
        // Delphi: info[0] the address, info[1] the object (its VMT's class
        // name at -44, its message an AnsiString at +4).
        if code == 0x0eed_fade && n >= 2 && info[1] > 0x10000 {
            let obj = info[1] as *const u32;
            let vmt = obj.read();
            if vmt > 0x10000 {
                let name = ((vmt as usize - 44) as *const u32).read() as *const u8;
                if !name.is_null() {
                    b.push(b' ');
                    b.extend_from_slice(core::slice::from_raw_parts(name.add(1), name.read() as usize));
                }
                let msg = obj.add(1).read() as *const u8;
                if !msg.is_null() {
                    let len = ((msg as usize - 4) as *const u32).read().min(200) as usize;
                    b.extend_from_slice(b": ");
                    b.extend_from_slice(core::slice::from_raw_parts(msg, len));
                }
            }
        }
        // MSVC C++: info[1] the object, info[2] its ThrowInfo (the first
        // catchable type's TypeDescriptor name); a std::exception's message
        // (VC10 and later: the char * after the vtable).
        let ok = |p: u32| p > 0x10000 && p < 0xc000_0000;
        // A delay-load failure (module or procedure not found): info[0] a
        // DelayLoadInfo (the DLL's name at +12; by name? at +16, the
        // name or ordinal at +20).
        if (code == 0xc06d_007e || code == 0xc06d_007f) && n >= 1 && ok(info[0]) {
            let dli = info[0];
            let cstr = |b: &mut alloc::vec::Vec<u8>, p: u32| {
                let mut i = 0;
                while i < 100 && ((p + i) as *const u8).read() != 0 {
                    b.push(((p + i) as *const u8).read());
                    i += 1;
                }
            };
            let dll = ((dli + 12) as *const u32).read();
            if ok(dll) {
                b.push(b' ');
                cstr(&mut b, dll);
            }
            let by_name = ((dli + 16) as *const u32).read() != 0;
            let proc = ((dli + 20) as *const u32).read();
            b.push(b'!');
            if by_name && ok(proc) {
                cstr(&mut b, proc);
            } else {
                hex(&mut b, proc);
            }
        }
        if (code == 0xe06d_7363 || code == 0xc000_0005) && ok(ebp) && ebp & 3 == 0 {
            // The frames: where _CxxThrowException, or the code that
            // faulted, was called from.
            b.extend_from_slice(b" from ");
            hex(&mut b, ((ebp + 4) as *const u32).read());
            if code == 0xc000_0005 {
                where_is(&mut b, ((ebp + 4) as *const u32).read());
            }
            // And the frames above that one, while EBP chains go up.
            let mut f = ebp;
            for _ in 0..6 {
                let next = (f as *const u32).read();
                // (A frame further up the same stack: code without frame
                // pointers leaves EBP holding anything.)
                if next <= f || next - f > 0x10_0000 || next & 3 != 0 || !readable(next) {
                    break;
                }
                f = next;
                b.push(b'<');
                hex(&mut b, ((f + 4) as *const u32).read());
                if code == 0xc000_0005 {
                    where_is(&mut b, ((f + 4) as *const u32).read());
                }
            }
        }
        if code == 0xe06d_7363 && n >= 3 && ok(info[2]) {
            let cta = ((info[2] + 12) as *const u32).read();
            if ok(cta) && (cta as *const u32).read() > 0 {
                let ct = ((cta + 4) as *const u32).read();
                let td = if ok(ct) { ((ct + 4) as *const u32).read() } else { 0 };
                if ok(td) {
                    b.push(b' ');
                    let name = (td + 8) as *const u8;
                    let mut i = 0;
                    while i < 100 && name.add(i).read() != 0 {
                        b.push(name.add(i).read());
                        i += 1;
                    }
                }
            }
            if ok(info[1]) {
                let msg = ((info[1] + 4) as *const u32).read();
                if ok(msg) && readable(msg) {
                    b.extend_from_slice(b": ");
                    let mut i = 0;
                    while i < 200 {
                        let c = (msg as *const u8).add(i).read();
                        if c == 0 || !(0x20..0x7f).contains(&c) {
                            break;
                        }
                        b.push(c);
                        i += 1;
                    }
                }
            }
        }
        if code == 0xe043_4352 && ok(ebp) {
            log_clr(&mut b, ebp);
        }
        b.push(0);
        Rs2DebugTrace(b.as_ptr());
        if code == 0xe043_4352 && ON == 4 && ok(ebp) {
            log_stack(ebp & !3);
        }
        EXC_VERBOSE = match ON { 3 => 1, 4 => 3, _ => 0 };
    }
}

/// W32EXC=3: where the code on the stack above `from` was called from (the
/// values there that follow a call instruction), ten to a line.
unsafe fn log_stack(from: u32) {
    let (mut b, mut n) = (alloc::vec::Vec::new(), 0);
    for i in 0..0x1800 {
        let p = from + i * 4;
        if p & 0xfff < 4 && !unsafe { readable(p) } {
            break;
        }
        let v = unsafe { (p as *const u32).read() };
        if v < 0x10_0000 || v >= 0xc000_0000 || !unsafe { readable(v - 8) } {
            continue;
        }
        let c = |k: u32| unsafe { ((v - k) as *const u8).read() };
        let after_call = c(5) == 0xe8 || [2, 3, 6, 7].iter().any(|&k| c(k) == 0xff && c(k - 1) >> 3 & 7 == 2);
        if !after_call {
            continue;
        }
        b.extend_from_slice(alloc::format!(" {v:X}").as_bytes());
        unsafe { where_is(&mut b, v) };
        n += 1;
        if n % 10 == 0 {
            b.push(0);
            unsafe { Rs2DebugTrace(b.as_ptr()) };
            b.clear();
        }
    }
    b.push(0);
    unsafe { Rs2DebugTrace(b.as_ptr()) };
}

/// A .NET 4 exception's HRESULT and message, and those of the exceptions
/// in it: the object is on the stack of the code that raises it, and has
/// 0xE0434352 in itself (System.Exception's _xcode, its last field, 8 after
/// _HResult; _message is at 0x10, _innerException at 0x18).
unsafe fn log_clr(b: &mut alloc::vec::Vec<u8>, from: u32) {
    let rd = |p: u32| if p & 3 == 0 && unsafe { readable(p) } { unsafe { (p as *const u32).read() } } else { 0 };
    let xcode = |v: u32| (0x30..0x60).step_by(4).find(|&o| rd(v + o) == 0xe043_4352);
    let mut obj = 0;
    for i in 0..0x800 {
        let v = rd(from + i * 4);
        if v > 0x1_0000 && v & 3 == 0 && v < 0xc000_0000 && (v < from || v > from + 0x1_0000) && rd(v) > 0x1_0000 && xcode(v).is_some() {
            obj = v;
            break;
        }
    }
    for _ in 0..4 {
        if obj == 0 {
            break;
        }
        b.extend_from_slice(alloc::format!(" [{:08X} ", xcode(obj).map_or(0, |o| rd(obj + o - 8))).as_bytes());
        // A String: its method table, length, characters.
        let msg = rd(obj + 0x10);
        for i in 0..rd(msg + 4).min(400) {
            let c = (rd((msg + 8 + i * 2) & !3) >> ((msg + 8 + i * 2) & 2) * 8) as u16;
            b.push(if (0x20..0x7f).contains(&c) { c as u8 } else { b'.' });
        }
        b.push(b']');
        obj = rd(obj + 0x18);
    }
}

/// W32EXC=2: a CPU exception's data address (an access violation's) and
/// registers; for a stack overflow, the code addresses on the stack.
unsafe fn log_regs(rec: &ExceptionRecord, c: &Context) {
    if unsafe { EXC_VERBOSE } == 0 {
        return;
    }
    let s = alloc::format!(
        "w32:   addr {:08X} eax {:08X} ebx {:08X} ecx {:08X} edx {:08X} esi {:08X} edi {:08X} ebp {:08X} esp {:08X}\0",
        if rec.nparams >= 2 { rec.info[1] } else { 0 },
        c.eax, c.ebx, c.ecx, c.edx, c.esi, c.edi, c.ebp, c.esp
    );
    unsafe { Rs2DebugTrace(s.as_ptr()) };
    // W32EXC=3: the first code addresses on the stack (the calls that led
    // here, with stale ones among them).
    if unsafe { EXC_VERBOSE } == 3 && rec.code != 0xC000_00FD {
        let mut out = alloc::format!("w32:   stack {:08X}:", c.esp);
        let (mut p, mut n) = (c.esp & !3, 0);
        while n < 32 && p < c.esp.saturating_add(0x2000) && unsafe { readable(p) } {
            let v = unsafe { (p as *const u32).read() };
            // In a PE module, or where rs2's own DLLs are.
            let mut name = alloc::vec::Vec::new();
            if v >= 0x40_0000 {
                unsafe { where_is(&mut name, v) };
            }
            if !name.is_empty() || (0x1000_0000..0x2000_0000).contains(&v) {
                out.push_str(&alloc::format!(" {v:08X}{}", alloc::string::String::from_utf8_lossy(&name)));
                n += 1;
            }
            p += 4;
        }
        out.push('\0');
        unsafe { Rs2DebugTrace(out.as_ptr()) };
    }
    // A stack overflow: the code addresses on the stack, the most frequent
    // first (a recursion's return addresses repeat), and how deep it is.
    if rec.code == 0xC000_00FD {
        let mut seen: alloc::vec::Vec<(u32, u32)> = alloc::vec::Vec::new();
        let mut p = c.esp & !3;
        while p < c.esp.saturating_add(0x40_0000) && unsafe { readable(p) } {
            let v = unsafe { (p as *const u32).read() };
            if (0x0040_0000..0x2000_0000).contains(&v) {
                match seen.iter_mut().find(|e| e.0 == v) {
                    Some(e) => e.1 += 1,
                    None => seen.push((v, 1)),
                }
            }
            p += 4;
        }
        seen.sort_by(|a, b| b.1.cmp(&a.1));
        let mut out = alloc::format!("w32:   stack {:08X}..{:08X}, most frequent:", c.esp, p);
        for (v, n) in seen.iter().take(24) {
            out.push_str(&alloc::format!(" {v:08X}x{n}"));
        }
        out.push('\0');
        unsafe { Rs2DebugTrace(out.as_ptr()) };
    }
}

/// To the kernel log: the handler that continued a noncontinuable
/// exception (the process ends with STATUS_NONCONTINUABLE_EXCEPTION).
unsafe fn log_bad_handler(handler: u32, frame: u32, code: u32) {
    let mut b: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    let hex = |b: &mut alloc::vec::Vec<u8>, v: u32| {
        for i in (0..8).rev() {
            b.push(b"0123456789ABCDEF"[((v >> (i * 4)) & 15) as usize]);
        }
    };
    b.extend_from_slice(b"w32: handler ");
    hex(&mut b, handler);
    b.extend_from_slice(b" (frame ");
    hex(&mut b, frame);
    b.extend_from_slice(b") continued noncontinuable exception ");
    hex(&mut b, code);
    b.push(0);
    unsafe { Rs2DebugTrace(b.as_ptr()) };
}

// ---- Windows structures ----

pub const EXCEPTION_NONCONTINUABLE: u32 = 0x01;
pub const EXCEPTION_UNWINDING: u32 = 0x02;
pub const EXCEPTION_EXIT_UNWIND: u32 = 0x04;
pub const EXCEPTION_NESTED_CALL: u32 = 0x10;

pub const STATUS_UNWIND: u32 = 0xC000_0027;
pub const STATUS_NONCONTINUABLE_EXCEPTION: u32 = 0xC000_0025;
pub const STATUS_INVALID_DISPOSITION: u32 = 0xC000_0026;

const DISPOSITION_CONTINUE_EXECUTION: u32 = 0;
const DISPOSITION_CONTINUE_SEARCH: u32 = 1;
const DISPOSITION_NESTED_EXCEPTION: u32 = 2;
const DISPOSITION_COLLIDED_UNWIND: u32 = 3;

const END_OF_CHAIN: u32 = 0xffff_ffff;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExceptionRecord {
    pub code: u32,
    pub flags: u32,
    pub record: *mut ExceptionRecord,
    pub address: u32,
    pub nparams: u32,
    pub info: [u32; 15],
}

/// CONTEXT (i386), 0x2cc bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Context {
    pub flags: u32,
    pub dr: [u32; 6],
    pub float_save: [u8; 112],
    pub gs: u32,
    pub fs: u32,
    pub es: u32,
    pub ds: u32,
    pub edi: u32,
    pub esi: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub ebp: u32,
    pub eip: u32,
    pub cs: u32,
    pub eflags: u32,
    pub esp: u32,
    pub ss: u32,
    pub extended: [u8; 512],
}

const _: () = assert!(core::mem::size_of::<Context>() == 0x2cc);
const _: () = assert!(core::mem::size_of::<ExceptionRecord>() == 0x50);

#[repr(C)]
pub struct ExceptionPointers {
    pub record: *mut ExceptionRecord,
    pub context: *mut Context,
}

// ---- The TEB ----

pub mod teb {
    pub const EXCEPTION_LIST: usize = 0x00;
    pub const STACK_BASE: usize = 0x04;
    pub const STACK_LIMIT: usize = 0x08;
    pub const SELF: usize = 0x18;
    pub const TLS_POINTER: usize = 0x2c;
    pub const PEB: usize = 0x30;
    pub const LAST_ERROR: usize = 0x34;
    pub const TLS_SLOTS: usize = 0xe10;
}

/// The running thread's TEB.
#[inline]
pub fn teb() -> *mut u8 {
    let t: u32;
    unsafe { core::arch::asm!("mov {}, fs:[0x18]", out(reg) t, options(nostack, readonly, preserves_flags)) };
    t as *mut u8
}

/// As W32KERN's: the locks the thread is in, which it is not suspended in.
fn busy(n: i32) {
    const TEB_BUSY: usize = 0x1e4;
    unsafe { set_teb_u32(TEB_BUSY, teb_u32(TEB_BUSY).wrapping_add(n as u32)) };
}

unsafe fn teb_u32(off: usize) -> u32 {
    unsafe { (teb().add(off) as *const u32).read_volatile() }
}

unsafe fn set_teb_u32(off: usize, v: u32) {
    unsafe { (teb().add(off) as *mut u32).write_volatile(v) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtCurrentTeb() -> *mut u8 {
    teb()
}

// ---- Calling into Windows code ----
//
// Windows code may use any convention for its callbacks and need not
// keep EBX, ESI, EDI and EBP the way the C ABI says (Delphi's handlers),
// nor keep the stack 16-byte aligned: these shims save the registers,
// restore ESP whoever popped the arguments, and realign for Rust.

core::arch::global_asm!(
    // rs2_call4(fn, a, b, c, d): fn(a, b, c, d), cdecl or stdcall.
    ".globl rs2_call4",
    "rs2_call4:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "push dword ptr [ebp+24]",
    "push dword ptr [ebp+20]",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+12]",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
    // rs2_exec_handler(handler, rec, frame, ctx, dc, guard): handler(rec,
    // frame, ctx, dc) with a registration of our own at the head of the
    // chain while it runs ({next, guard, frame}), as Windows's
    // RtlpExecuteHandlerForException/ForUnwind: an exception raised in
    // the handler meets the guard first, and MSVC's _UnwindNestedFrames,
    // which puts the head it found back after unwinding, puts back that
    // registration and not one of the program's own (which would make the
    // chain a loop).
    ".globl rs2_exec_handler",
    "rs2_exec_handler:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+28]",
    "push dword ptr fs:[0]",
    "mov fs:[0], esp",
    "push dword ptr [ebp+24]",
    "push dword ptr [ebp+20]",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+12]",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-24]",
    "pop ecx",
    "mov fs:[0], ecx",
    "add esp, 8",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
    // The kernel's entry to the dispatcher: [esp+4] the record, [esp+8]
    // the context.
    ".globl rs2_w32_kidispatch",
    "rs2_w32_kidispatch:",
    "mov eax, [esp+4]",
    "mov ecx, [esp+8]",
    "and esp, -16",
    "sub esp, 8",
    "push ecx",
    "push eax",
    "call rs2_w32_dispatch",
    "ud2",
    // Rs2W32Start(entry, base, peb), entered by the kernel.
    ".globl Rs2W32Start",
    "Rs2W32Start:",
    "mov eax, [esp+4]",
    "mov ecx, [esp+8]",
    "mov edx, [esp+12]",
    "and esp, -16",
    "sub esp, 4",
    "push edx",
    "push ecx",
    "push eax",
    "call rs2_w32_start",
    "ud2",
    // Rs2W32Raise(code, flags, nparams, params), stdcall: RaiseException.
    // The context is the caller's as after the return.
    ".globl Rs2W32Raise",
    "Rs2W32Raise:",
    "push ebp",
    "mov ebp, esp",
    "sub esp, 0x330",
    "and esp, -16",
    "mov [esp+0xb0], eax",
    "mov [esp+0xac], ecx",
    "mov [esp+0xa8], edx",
    "mov [esp+0xa4], ebx",
    "mov [esp+0xa0], esi",
    "mov [esp+0x9c], edi",
    "mov eax, [ebp]",
    "mov [esp+0xb4], eax",
    "mov eax, [ebp+4]",
    "mov [esp+0xb8], eax",
    "lea eax, [ebp+24]",
    "mov [esp+0xc4], eax",
    "xor eax, eax",
    "mov ax, cs",
    "mov [esp+0xbc], eax",
    "mov ax, ss",
    "mov [esp+0xc8], eax",
    "mov ax, ds",
    "mov [esp+0x98], eax",
    "mov ax, es",
    "mov [esp+0x94], eax",
    "mov ax, fs",
    "mov [esp+0x90], eax",
    "mov ax, gs",
    "mov [esp+0x8c], eax",
    "pushfd",
    "pop eax",
    "mov [esp+0xc0], eax",
    "mov eax, esp",
    "lea ecx, [esp+0x2d0]",
    "push 0",
    "push 0",
    "push dword ptr [ebp+20]",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+12]",
    "push dword ptr [ebp+8]",
    "push eax",
    "push ecx",
    "call rs2_w32_raise",
    "ud2",
    // RtlCaptureContext(ctx), stdcall: the caller's registers, as after
    // the return.
    ".globl RtlCaptureContext",
    "RtlCaptureContext:",
    "push eax",
    "mov eax, [esp+8]",
    "mov dword ptr [eax], 0x10007",
    "mov [eax+0xac], ecx",
    "mov [eax+0xa8], edx",
    "mov [eax+0xa4], ebx",
    "mov [eax+0xa0], esi",
    "mov [eax+0x9c], edi",
    "mov [eax+0xb4], ebp",
    "mov ecx, [esp+4]",
    "mov [eax+0xb8], ecx",
    "lea ecx, [esp+12]",
    "mov [eax+0xc4], ecx",
    "pop ecx",
    "mov [eax+0xb0], ecx",
    "xor ecx, ecx",
    "mov cx, cs",
    "mov [eax+0xbc], ecx",
    "mov cx, ss",
    "mov [eax+0xc8], ecx",
    "mov cx, ds",
    "mov [eax+0x98], ecx",
    "mov cx, es",
    "mov [eax+0x94], ecx",
    "mov cx, fs",
    "mov [eax+0x90], ecx",
    "mov cx, gs",
    "mov [eax+0x8c], ecx",
    "pushfd",
    "pop ecx",
    "mov [eax+0xc0], ecx",
    "mov ecx, [eax+0xac]",
    "mov eax, [eax+0xb0]",
    "ret 4",
);

unsafe extern "C" {
    fn rs2_exec_handler(f: u32, rec: u32, frame: u32, ctx: u32, dc: u32, guard: u32) -> u32;
    fn rs2_call4(f: u32, a: u32, b: u32, c: u32, d: u32) -> u32;
    fn rs2_w32_kidispatch();
}

/// Call Windows code `f(a, b, c, d)` (cdecl or stdcall; extra arguments
/// are harmless for either).
pub fn call(f: u32, a: u32, b: u32, c: u32, d: u32) -> u32 {
    unsafe { rs2_call4(f, a, b, c, d) }
}

// ---- A lock ----

pub struct Lock(AtomicBool);

impl Lock {
    pub const fn new() -> Lock {
        Lock(AtomicBool::new(false))
    }

    pub fn lock(&self) -> LockGuard<'_> {
        busy(1);
        while self.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        LockGuard(self)
    }
}

pub struct LockGuard<'a>(&'a Lock);

impl Drop for LockGuard<'_> {
    fn drop(&mut self) {
        (self.0).0.store(false, Ordering::Release);
        busy(-1);
    }
}

// ---- Modules ----

/// A PE module of the process.
#[derive(Clone, Copy)]
struct Mod {
    base: u32,
    hmte: u32,
    /// DLL_PROCESS_ATTACH done (or the program itself).
    attached: bool,
    /// Its TLS index, if it has a TLS directory.
    tls: Option<u32>,
}

static MODS: Lock = Lock::new();
static mut MODULES: Vec<Mod> = Vec::new();
static mut TLS_TEMPLATES: Vec<pe::Tls> = Vec::new();
static EXE_BASE: AtomicU32 = AtomicU32::new(0);

const DLL_PROCESS_DETACH: u32 = 0;
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

#[allow(static_mut_refs)]
fn modules() -> &'static mut Vec<Mod> {
    unsafe { &mut MODULES }
}

#[allow(static_mut_refs)]
fn tls_templates() -> &'static mut Vec<pe::Tls> {
    unsafe { &mut TLS_TEMPLATES }
}

/// The kernel's list of the process's PE modules, dependencies first.
fn kernel_modules() -> Vec<(u32, u32)> {
    let mut buf = alloc::vec![0u32; 128];
    loop {
        let max = buf.len() as u32 / 2;
        let n = unsafe { Rs2W32Modules(buf.as_mut_ptr(), max) };
        if n <= max {
            return buf[..n as usize * 2].chunks(2).map(|c| (c[0], c[1])).collect();
        }
        buf = alloc::vec![0u32; n as usize * 2 + 16];
    }
}

/// Bring the module list up to date: new modules get their TLS index.
/// Returns the ones that need DLL_PROCESS_ATTACH, in order.
fn refresh() -> Vec<Mod> {
    let _g = MODS.lock();
    let exe = EXE_BASE.load(Ordering::Relaxed);
    let mut new = Vec::new();
    for (base, hmte) in kernel_modules() {
        if modules().iter().any(|m| m.base == base) {
            continue;
        }
        let mut m = Mod { base, hmte, attached: base == exe, tls: None };
        if let Some(t) = unsafe { pe::tls(base) } {
            let index = tls_templates().len() as u32;
            unsafe { (t.index as *mut u32).write(index) };
            tls_templates().push(t);
            m.tls = Some(index);
        }
        modules().push(m);
        if !m.attached {
            new.push(m);
        }
    }
    new
}

/// The running thread's TLS blocks: one per module with a TLS directory,
/// a copy of its template (TEB+0x2C points to the array).
fn tls_alloc_thread() {
    let templates: Vec<pe::Tls> = {
        let _g = MODS.lock();
        tls_templates().clone()
    };
    if templates.is_empty() {
        return;
    }
    let old = unsafe { teb_u32(teb::TLS_POINTER) } as *mut u32;
    let mut have = 0;
    if !old.is_null() {
        // The array's length is kept in the word before it.
        have = unsafe { old.sub(1).read() } as usize;
    }
    if have >= templates.len() {
        return;
    }
    let mut arr: Vec<u32> = Vec::with_capacity(templates.len() + 1);
    arr.push(templates.len() as u32);
    for (i, t) in templates.iter().enumerate() {
        if i < have {
            arr.push(unsafe { old.add(i).read() });
            continue;
        }
        let size = (t.end - t.start) as usize + t.zero_fill as usize;
        let mut b: Vec<u8> = alloc::vec![0u8; size.max(4)];
        unsafe { core::ptr::copy_nonoverlapping(t.start as *const u8, b.as_mut_ptr(), (t.end - t.start) as usize) };
        arr.push(b.as_mut_ptr() as u32);
        core::mem::forget(b);
    }
    let p = arr.as_mut_ptr();
    core::mem::forget(arr);
    unsafe { set_teb_u32(teb::TLS_POINTER, p.add(1) as u32) };
}

fn tls_callbacks(m: &Mod, reason: u32) {
    if m.tls.is_none() {
        return;
    }
    let Some(t) = (unsafe { pe::tls(m.base) }) else { return };
    let mut at = t.callbacks;
    if at == 0 {
        return;
    }
    loop {
        let f = unsafe { (at as *const u32).read() };
        if f == 0 {
            break;
        }
        call(f, m.base, reason, 0, 0);
        at += 4;
    }
}

/// Call a DLL's entry point (and TLS callbacks). False if DllMain
/// refused DLL_PROCESS_ATTACH.
fn dll_main(m: &Mod, reason: u32, reserved: u32) -> bool {
    tls_callbacks(m, reason);
    let entry = unsafe { pe::entry(m.base) };
    if entry == 0 || m.base == EXE_BASE.load(Ordering::Relaxed) {
        return true;
    }
    call(entry, m.base, reason, reserved, 0) != 0 || reason != DLL_PROCESS_ATTACH
}

fn attach_new(reserved: u32) -> bool {
    // Every module not attached yet: also those another call brought into
    // the list (LoadLibrary asks Rs2W32BaseOfHmte first, which refreshes
    // it), not only the ones this refresh finds.
    refresh();
    let new: Vec<Mod> = {
        let _g = MODS.lock();
        modules().iter().filter(|m| !m.attached).copied().collect()
    };
    tls_alloc_thread();
    let mut ok = true;
    for m in &new {
        // Marked first: a DllMain that loads a DLL comes back here.
        {
            let _g = MODS.lock();
            match modules().iter_mut().find(|x| x.base == m.base) {
                Some(x) if !x.attached => x.attached = true,
                _ => continue,
            }
        }
        if !dll_main(m, DLL_PROCESS_ATTACH, reserved) {
            ok = false;
        }
    }
    ok
}

/// LoadLibrary brought DLLs in: their DLL_PROCESS_ATTACH. 0, or 1 if a
/// DllMain refused.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32InitModules() -> u32 {
    if attach_new(0) { 0 } else { 1 }
}

/// A new thread (W32KERN's thread start): its TLS, DLL_THREAD_ATTACH.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32ThreadAttach() {
    tls_alloc_thread();
    let ms: Vec<Mod> = {
        let _g = MODS.lock();
        modules().iter().filter(|m| m.attached).copied().collect()
    };
    for m in &ms {
        dll_main(m, DLL_THREAD_ATTACH, 0);
    }
}

/// A thread ends (ExitThread): DLL_THREAD_DETACH, last loaded first.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32ThreadDetach() {
    let ms: Vec<Mod> = {
        let _g = MODS.lock();
        modules().iter().filter(|m| m.attached).copied().collect()
    };
    for m in ms.iter().rev() {
        dll_main(m, DLL_THREAD_DETACH, 0);
    }
}

static DETACHED: AtomicBool = AtomicBool::new(false);

/// The process ends (ExitProcess): DLL_PROCESS_DETACH, last loaded first.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32ProcessDetach() {
    if DETACHED.swap(true, Ordering::AcqRel) {
        return;
    }
    let ms: Vec<Mod> = {
        let _g = MODS.lock();
        modules().iter().filter(|m| m.attached).copied().collect()
    };
    for m in ms.iter().rev() {
        dll_main(m, DLL_PROCESS_DETACH, 1);
    }
}

/// The OS/2 module handle of the PE module at `base` (or a module
/// handle: itself), 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32HmteOfBase(base: u32) -> u32 {
    if base != 0 && base < 0x10000 {
        return base;
    }
    let found = {
        let _g = MODS.lock();
        modules().iter().find(|m| m.base == base).map(|m| m.hmte)
    };
    match found {
        Some(h) => h,
        None => {
            // Loaded since the list was last brought up to date.
            refresh();
            let _g = MODS.lock();
            modules().iter().find(|m| m.base == base).map_or(0, |m| m.hmte)
        }
    }
}

/// The image base of the PE module with OS/2 module handle `hmte`, 0 if
/// it is not a PE module.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32BaseOfHmte(hmte: u32) -> u32 {
    refresh();
    let _g = MODS.lock();
    modules().iter().find(|m| m.hmte == hmte).map_or(0, |m| m.base)
}

/// The PE module containing `addr`: its base, or 0.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32ModuleOfAddress(addr: u32) -> u32 {
    let _g = MODS.lock();
    for m in modules().iter() {
        let size = unsafe { pe::image_size(m.base) };
        if addr >= m.base && addr - m.base < size {
            return m.base;
        }
    }
    0
}

/// DLLs that whoever started the program (suspended) has put into its
/// import table, as Detours does (Visual C++'s TRACKER.EXE, for
/// FILETRACKER.DLL): the table is then outside the image. The kernel has
/// bound the program's own.
unsafe fn added_imports(base: u32) {
    let size = unsafe { pe::image_size(base) };
    let Some((at, _)) = (unsafe { pe::dir(base, 1) }).filter(|d| d.0 >= size) else { return };
    let g = |a: u32| unsafe { (a as *const u32).read_unaligned() };
    for d in (base.wrapping_add(at)..).step_by(20) {
        let (names, name, iat) = (g(d), g(d + 12), g(d + 16));
        if name == 0 {
            break;
        }
        if iat < size {
            continue;
        }
        let (mut h, mut f) = (0, [0u8; 260]);
        if unsafe { os2::DosLoadModule(f.as_mut_ptr(), 260, base.wrapping_add(name) as *const u8, &mut h) } != 0 {
            continue;
        }
        for i in (0..).step_by(4) {
            let t = g(base.wrapping_add(if names != 0 { names } else { iat }) + i);
            if t == 0 {
                break;
            }
            let mut p = 0usize;
            let (ord, s) = if t >> 31 != 0 { (t & 0xffff, core::ptr::null()) } else { (0, base.wrapping_add(t + 2) as *const u8) };
            unsafe {
                os2::DosQueryProcAddr(h, ord, s, &mut p);
                ((base.wrapping_add(iat) + i) as *mut u32).write_unaligned(p as u32);
            }
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rs2_w32_start(entry: u32, base: u32, _peb: u32) -> ! {
    EXE_BASE.store(base, Ordering::Relaxed);
    unsafe { Rs2W32Init(rs2_w32_kidispatch as *const () as u32) };
    unsafe { added_imports(base) };
    if !attach_new(1) {
        // A DLL refused to start: as Windows, the program does not run
        // (STATUS_DLL_INIT_FAILED).
        Rs2W32ProcessDetach();
        unsafe { os2::DosExit(1, 0xC000_0142) };
    }
    // The program's own TLS callbacks, after its DLLs' entry points (as
    // Windows calls them).
    let exe = {
        let _g = MODS.lock();
        modules().iter().find(|m| m.base == base).copied()
    };
    if let Some(m) = exe {
        tls_callbacks(&m, DLL_PROCESS_ATTACH);
    }
    let peb = unsafe { teb_u32(teb::PEB) };
    let code = call(entry, peb, 0, 0, 0);
    Rs2W32ProcessDetach();
    unsafe { os2::DosExit(1, code) };
    loop {}
}

// ---- Exceptions ----

static TOP_FILTER: AtomicU32 = AtomicU32::new(0);

/// SetUnhandledExceptionFilter: the previous filter.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32SetUnhandledFilter(f: u32) -> u32 {
    TOP_FILTER.swap(f, Ordering::AcqRel)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32QueryUnhandledFilter() -> u32 {
    TOP_FILTER.load(Ordering::Acquire)
}

const EXCEPTION_EXECUTE_HANDLER: i32 = 1;
const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;

fn frame_ok(frame: u32) -> bool {
    let (base, limit) = unsafe { (teb_u32(teb::STACK_BASE), teb_u32(teb::STACK_LIMIT)) };
    // The limit is the lowest committed page; frames are above it, and
    // below the base. A thread whose TEB says nothing useful passes.
    frame & 3 == 0 && (base == 0 || (frame < base && frame >= limit.saturating_sub(0x1000_0000)))
}

#[unsafe(no_mangle)]
extern "C" fn rs2_w32_dispatch(rec: *mut ExceptionRecord, ctx: *mut Context) -> ! {
    // A CPU exception: logged as a raise is (W32EXC).
    unsafe { log_raise((*rec).code, (*rec).address, &(*rec).info, (*rec).nparams, (*ctx).ebp) };
    unsafe { log_regs(&*rec, &*ctx) };
    unsafe { dispatch(rec, ctx) }
}

#[unsafe(no_mangle)]
extern "C" fn rs2_w32_raise(rec: *mut ExceptionRecord, ctx: *mut Context, code: u32, flags: u32, nparams: u32, params: *const u32) -> ! {
    unsafe {
        let c = &mut *ctx;
        c.flags = 0x10007;
        c.dr = [0; 6];
        c.float_save = [0; 112];
        c.extended = [0; 512];
        let r = &mut *rec;
        r.code = code;
        r.flags = flags & EXCEPTION_NONCONTINUABLE;
        r.record = core::ptr::null_mut();
        r.address = c.eip;
        r.nparams = nparams.min(15);
        r.info = [0; 15];
        if !params.is_null() {
            for i in 0..r.nparams as usize {
                r.info[i] = params.add(i).read();
            }
        }
        // Visual C++'s delay-load helper found no such function in a
        // Windows system DLL: W32STUB's polite stub, as the loader binds a
        // static import of it (the helper goes on with DelayLoadInfo's
        // pfnCur when the raise returns).
        if code == 0xc06d_007f && r.nparams >= 1 {
            if let Some(p) = delay_stub(r.info[0]) {
                ((r.info[0] + 28) as *mut u32).write(p);
                Rs2W32Continue(ctx);
            }
        }
        log_raise(code, r.address, &r.info, r.nparams, c.ebp);
        // A debugger has the first chance (it handled it: the caller goes
        // on after the raise).
        if Rs2W32DebugRaise(rec) != 0 {
            Rs2W32Continue(ctx);
        }
        dispatch(rec, ctx)
    }
}

/// W32STUB's stub for the function a delay-load DelayLoadInfo names
/// ("DLL.Name": by name, of a DLL W32STUB has stubs of).
unsafe fn delay_stub(dli: u32) -> Option<u32> {
    let ok = |p: u32| p > 0x10000 && p < 0xc000_0000;
    if !ok(dli) || !unsafe { readable(dli + 12) } || !unsafe { readable(dli + 20) } {
        return None;
    }
    let (dll, by_name, name) = unsafe { (((dli + 12) as *const u32).read(), ((dli + 16) as *const u32).read(), ((dli + 20) as *const u32).read()) };
    if by_name == 0 || !ok(dll) || !ok(name) {
        return None;
    }
    let mut full: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    let mut i = 0;
    loop {
        let c = unsafe { ((dll + i) as *const u8).read() };
        if c == 0 || c == b'.' || i > 64 {
            break;
        }
        full.push(c.to_ascii_uppercase());
        i += 1;
    }
    full.push(b'.');
    let mut i = 0;
    loop {
        let c = unsafe { ((name + i) as *const u8).read() };
        if c == 0 || i > 200 {
            break;
        }
        full.push(c);
        i += 1;
    }
    full.push(0);
    let mut fail = [0u8; 16];
    let mut h = 0u32;
    if unsafe { DosLoadModule(fail.as_mut_ptr(), 16, b"W32STUB\0".as_ptr(), &mut h) } != 0 {
        return None;
    }
    let mut p = 0u32;
    if unsafe { DosQueryProcAddr(h, 0, full.as_ptr(), &mut p) } != 0 || p == 0 {
        return None;
    }
    Some(p)
}

/// RtlRaiseException(record): raise it with the caller's context.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlRaiseException(rec: *const ExceptionRecord) {
    let r = unsafe { &*rec };
    let n = r.nparams.min(15);
    unsafe { Rs2W32Raise(r.code, r.flags, n, r.info.as_ptr()) };
}

unsafe extern "stdcall" {
    fn Rs2W32Raise(code: u32, flags: u32, nparams: u32, params: *const u32);
}

/// Walk the frames; resume or end.
unsafe fn dispatch(rec: *mut ExceptionRecord, ctx: *mut Context) -> ! {
    unsafe {
        if vectored(&HANDLERS, rec, ctx) {
            resume(rec, ctx);
        }
        let mut frame = teb_u32(teb::EXCEPTION_LIST);
        let mut dc: u32 = 0;
        let mut nested: u32 = 0;
        while frame != END_OF_CHAIN && frame != 0 {
            if !frame_ok(frame) {
                (*rec).flags |= 0x08; // EXCEPTION_STACK_INVALID
                break;
            }
            let handler = (frame as *const u32).add(1).read();
            if frame == nested {
                (*rec).flags &= !EXCEPTION_NESTED_CALL;
                nested = 0;
            }
            let r = rs2_exec_handler(handler, rec as u32, frame, ctx as u32, &mut dc as *mut u32 as u32, guard_for_exception as *const () as u32);
            if EXC_VERBOSE == 3 {
                let mut b: Vec<u8> = Vec::new();
                b.extend_from_slice(b"w32:   frame");
                for (t, v) in [(&b" "[..], frame), (b" handler ", handler), (b" -> ", r)] {
                    b.extend_from_slice(t);
                    for i in (0..8).rev() {
                        b.push(b"0123456789ABCDEF"[(v >> (4 * i)) as usize & 15]);
                    }
                }
                b.push(0);
                Rs2DebugTrace(b.as_ptr());
            }
            match r {
                DISPOSITION_CONTINUE_EXECUTION => {
                    if (*rec).flags & EXCEPTION_NONCONTINUABLE != 0 {
                        log_bad_handler(handler, frame, (*rec).code);
                        raise_nested(rec, STATUS_NONCONTINUABLE_EXCEPTION);
                    }
                    resume(rec, ctx);
                }
                DISPOSITION_CONTINUE_SEARCH => {}
                DISPOSITION_NESTED_EXCEPTION => {
                    // Raised in a handler (of an earlier dispatch, whose
                    // frame `dc` is): the frames up to that one are
                    // searched as part of a nested call.
                    (*rec).flags |= EXCEPTION_NESTED_CALL;
                    if dc > nested {
                        nested = dc;
                    }
                }
                _ => {}
            }
            let next = (frame as *const u32).read();
            if next != END_OF_CHAIN && next <= frame {
                // A chain that goes down the stack (or loops) ends here.
                (*rec).flags |= 0x08; // EXCEPTION_STACK_INVALID
                break;
            }
            frame = next;
        }
        // Nobody: the unhandled exception filter.
        let f = TOP_FILTER.load(Ordering::Acquire);
        if f != 0 {
            let mut ep = ExceptionPointers { record: rec, context: ctx };
            match call(f, &mut ep as *mut ExceptionPointers as u32, 0, 0, 0) as i32 {
                EXCEPTION_CONTINUE_EXECUTION => {
                    resume(rec, ctx);
                }
                EXCEPTION_EXECUTE_HANDLER => {
                    // The process ends with the exception code.
                    Rs2W32ProcessDetach();
                    os2::DosExit(1, (*rec).code);
                }
                _ => {}
            }
        }
        Rs2W32Unhandled(rec, ctx);
        loop {}
    }
}

// ---- Vectored handlers ----

/// The handlers AddVectoredExceptionHandler (called before the frames')
/// and AddVectoredContinueHandler (before execution goes on) were given.
static HANDLERS: Vectored = Vectored::new();
static CONTINUE_HANDLERS: Vectored = Vectored::new();

struct Vectored {
    lock: AtomicBool,
    list: core::cell::UnsafeCell<Vec<(u32, u32)>>,
    count: AtomicU32,
}

unsafe impl Sync for Vectored {}

impl Vectored {
    const fn new() -> Vectored {
        Vectored { lock: AtomicBool::new(false), list: core::cell::UnsafeCell::new(Vec::new()), count: AtomicU32::new(0) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Vec<(u32, u32)>) -> R) -> R {
        busy(1);
        while self.lock.swap(true, Ordering::Acquire) {
            unsafe { os2::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.list.get() });
        self.count.store(unsafe { (*self.list.get()).len() } as u32, Ordering::Release);
        self.lock.store(false, Ordering::Release);
        busy(-1);
        r
    }

    fn add(&self, first: u32, f: u32) -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(0x5645_0000);
        let h = NEXT.fetch_add(4, Ordering::Relaxed);
        self.with(|l| l.insert(if first != 0 { 0 } else { l.len() }, (h, f)));
        h
    }

    fn remove(&self, h: u32) -> u32 {
        self.with(|l| match l.iter().position(|x| x.0 == h) {
            Some(i) => {
                l.remove(i);
                1
            }
            None => 0,
        })
    }
}

/// Call a list's handlers until one says the execution is to go on.
unsafe fn vectored(v: &Vectored, rec: *mut ExceptionRecord, ctx: *mut Context) -> bool {
    if v.count.load(Ordering::Acquire) == 0 {
        return false;
    }
    let mut ep = ExceptionPointers { record: rec, context: ctx };
    v.with(|l| l.clone())
        .iter()
        .any(|&(_, f)| unsafe { call(f, &mut ep as *mut ExceptionPointers as u32, 0, 0, 0) } as i32 == EXCEPTION_CONTINUE_EXECUTION)
}

/// Go on where the context says.
unsafe fn resume(rec: *mut ExceptionRecord, ctx: *mut Context) {
    unsafe {
        vectored(&CONTINUE_HANDLERS, rec, ctx);
        Rs2W32Continue(ctx);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAddVectoredExceptionHandler(first: u32, f: u32) -> u32 {
    HANDLERS.add(first, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlRemoveVectoredExceptionHandler(h: u32) -> u32 {
    HANDLERS.remove(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAddVectoredContinueHandler(first: u32, f: u32) -> u32 {
    CONTINUE_HANDLERS.add(first, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlRemoveVectoredContinueHandler(h: u32) -> u32 {
    CONTINUE_HANDLERS.remove(h)
}

/// The registration rs2_exec_handler puts in front of a handler called
/// for an exception: an exception raised inside that handler is a nested
/// one (ExceptionNestedException), its dispatch told of the frame being
/// handled ([reg+8]). An unwind passing it goes on (as Windows's).
extern "C" fn guard_for_exception(rec: *mut ExceptionRecord, reg: u32, _ctx: u32, dc: *mut u32) -> u32 {
    unsafe {
        if (*rec).flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) != 0 {
            return DISPOSITION_CONTINUE_SEARCH;
        }
        *dc = ((reg + 8) as *const u32).read();
    }
    DISPOSITION_NESTED_EXCEPTION
}

/// The registration in front of a handler called while unwinding: an
/// unwind that meets it collided with this one (ExceptionCollidedUnwind),
/// told of the frame this one had got to.
extern "C" fn guard_for_unwind(rec: *mut ExceptionRecord, reg: u32, _ctx: u32, dc: *mut u32) -> u32 {
    unsafe {
        if (*rec).flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) == 0 {
            return DISPOSITION_CONTINUE_SEARCH;
        }
        *dc = ((reg + 8) as *const u32).read();
    }
    DISPOSITION_COLLIDED_UNWIND
}

/// A handler did something not allowed (continued a noncontinuable
/// exception): a new exception whose record points to the first.
unsafe fn raise_nested(rec: *mut ExceptionRecord, code: u32) -> ! {
    unsafe {
        let mut r = *rec;
        r.code = code;
        r.flags = EXCEPTION_NONCONTINUABLE;
        r.record = rec;
        r.nparams = 0;
        Rs2W32Unhandled(&r, core::ptr::null());
        loop {}
    }
}

/// RtlUnwind(targetFrame, targetIp, record, returnValue): call the
/// handlers of the frames above `target` with EXCEPTION_UNWINDING and take
/// them off the chain, then return (as Windows on i386, to the caller,
/// with the return value).
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlUnwind(target: u32, _target_ip: u32, rec: *mut ExceptionRecord, retval: u32) -> u32 {
    unsafe {
        let mut own = ExceptionRecord { code: STATUS_UNWIND, flags: 0, record: core::ptr::null_mut(), address: 0, nparams: 0, info: [0; 15] };
        let rec = if rec.is_null() { &mut own as *mut ExceptionRecord } else { rec };
        (*rec).flags |= EXCEPTION_UNWINDING | if target == 0 || target == END_OF_CHAIN { EXCEPTION_EXIT_UNWIND } else { 0 };
        let mut ctx: Context = core::mem::zeroed();
        ctx.flags = 0x10007;
        let mut dc: u32 = 0;
        let mut frame = teb_u32(teb::EXCEPTION_LIST);
        while frame != END_OF_CHAIN && frame != 0 && frame != target {
            if !frame_ok(frame) {
                break;
            }
            let handler = (frame as *const u32).add(1).read();
            let r = rs2_exec_handler(handler, rec as u32, frame, &mut ctx as *mut Context as u32, &mut dc as *mut u32 as u32, guard_for_unwind as *const () as u32);
            if r == DISPOSITION_COLLIDED_UNWIND {
                // This unwind ran into an earlier one, which had got as
                // far as `dc`: go on from there.
                frame = dc;
            }
            let next = (frame as *const u32).read();
            set_teb_u32(teb::EXCEPTION_LIST, next);
            frame = next;
        }
        retval
    }
}

// ---- Small things NTDLL has ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlZeroMemory(d: *mut u8, n: usize) {
    unsafe { core::ptr::write_bytes(d, 0, n) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlFillMemory(d: *mut u8, n: usize, v: u8) {
    unsafe { core::ptr::write_bytes(d, v, n) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlMoveMemory(d: *mut u8, s: *const u8, n: usize) {
    unsafe { core::ptr::copy(s, d, n) };
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetVersionExW"]
    fn GetVersionExW(info: *mut u32) -> i32;
}

/// RtlGetVersion(PRTL_OSVERSIONINFOW): Windows XP, under a compatibility
/// layer for an older Windows too (as on Windows, where they do not reach
/// it). A layer for a newer one counts: it is there for programs XP is too
/// old for, and Java 8's installer asks here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlGetVersion(info: *mut u32) -> u32 {
    unsafe {
        let size = info.read();
        let mut v = [0u32; 71];
        v[0] = 284;
        if GetVersionExW(v.as_mut_ptr()) != 0 && v[1] > 5 {
            let n = (size as usize).min(284);
            core::ptr::copy_nonoverlapping((v.as_ptr() as *const u8).add(4), (info as *mut u8).add(4), n.saturating_sub(4));
            return 0;
        }
        info.add(1).write(5);
        info.add(2).write(1);
        info.add(3).write(2600);
        info.add(4).write(2);
        let csd = info.add(5) as *mut u16;
        let n = ((size as usize).saturating_sub(20) / 2).min(128);
        for i in 0..n {
            csd.add(i).write(b"Service Pack 3".get(i).map_or(0, |&c| c as u16));
        }
        // RTL_OSVERSIONINFOEXW: the pack, 3.0, and a workstation.
        if size >= 284 {
            info.add(69).write(3);
            info.add(70).write(1 << 16);
        }
    }
    0
}
