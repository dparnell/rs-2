//! Debugging another process: Windows' debug API over OS/2's DosDebug
//! (docs/WIN32.md, "Debugging").
//!
//! CreateProcess with DEBUG_PROCESS or DEBUG_ONLY_THIS_PROCESS starts the
//! program traced (DosExecPgm EXEC_TRACE) and a **session** for it: a
//! thread of ours that connects to it (DBG_C_Connect) and then lets it run
//! (DBG_C_Go, DBG_C_Continue) one notification at a time. Each
//! notification becomes a Windows debug event (or none, for an OS/2 DLL)
//! on a queue that WaitForDebugEvent takes from; the session waits for
//! ContinueDebugEvent before it lets the debuggee go on, as Windows keeps
//! a debuggee stopped from its event to the continue.
//!
//! | DosDebug | Windows |
//! |----------|---------|
//! | the program's DBG_N_ModuleLoad | CREATE_PROCESS_DEBUG_EVENT |
//! | DBG_N_ModuleLoad of a PE DLL | LOAD_DLL_DEBUG_EVENT (before its DllMain, as on Windows) |
//! | DBG_N_ModuleFree of a PE DLL | UNLOAD_DLL_DEBUG_EVENT |
//! | DBG_N_ThreadCreate, DBG_N_ThreadTerm | CREATE_THREAD_DEBUG_EVENT, EXIT_THREAD_DEBUG_EVENT |
//! | DBG_N_ProcTerm | EXIT_PROCESS_DEBUG_EVENT |
//! | DBG_N_Exception | EXCEPTION_DEBUG_EVENT (OS/2's codes as NT's), or OUTPUT_DEBUG_STRING_EVENT |
//! | DBG_N_Watchpoint | EXCEPTION_SINGLE_STEP |
//!
//! Windows' loader breakpoint (the first EXCEPTION_BREAKPOINT, after the
//! static DLLs are loaded, in NTDLL) is an INT 3 in W32KERN that thread 1
//! is started on, with its own first instruction to return to. A breakpoint is reported as Windows does on i386: the exception
//! address is the INT 3's, EIP is after it (DosDebug backs it up to the
//! INT 3). The continue status is the exception's verdict:
//! DBG_EXCEPTION_NOT_HANDLED passes it on to the program's handlers
//! (XCPT_CONTINUE_SEARCH), DBG_CONTINUE resumes (XCPT_CONTINUE_EXECUTION).
//! Software exceptions (RaiseException, OutputDebugString) reach the
//! debugger through `Rs2W32DebugRaise` (RS2API 435) in the debuggee.
//!
//! The debuggee's memory (Read/WriteProcessMemory) and its threads'
//! registers (Get/SetThreadContext) go through DosDebug too, which reads
//! and writes them whether it runs or not.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::handles::{self, Obj, CURRENT_PROCESS};
use crate::sync::{Kind, Waitable};
use crate::{err, fail, Global, FALSE, TRUE};

const STILL_ACTIVE: u32 = 259;

/// DosDebug commands and notifications (bsedos.h).
const DBG_C_READ_REG: i32 = 3;
const DBG_C_WRITE_REG: i32 = 6;
const DBG_C_GO: i32 = 7;
const DBG_C_TERM: i32 = 8;
const DBG_C_STOP: i32 = 10;
const DBG_C_FREEZE: i32 = 11;
const DBG_C_RESUME: i32 = 12;
const DBG_C_NUM_TO_ADDR: i32 = 13;
const DBG_C_READ_CO_REGS: i32 = 14;
const DBG_C_WRITE_CO_REGS: i32 = 15;
const DBG_C_CONNECT: i32 = 21;
const DBG_C_CLEAR_WATCH: i32 = 25;
const DBG_C_READ_MEM_BUF: i32 = 22;
const DBG_C_WRITE_MEM_BUF: i32 = 23;
const DBG_C_CONTINUE: i32 = 27;
const DBG_C_ADDR_TO_OBJECT: i32 = 28;
/// rs2's own: take a debuggee's access to pages away or give it back.
const DBG_C_RS2_PROTECT: i32 = 64;
/// rs2's own: debug a process that runs, and stop debugging it.
const DBG_C_RS2_ATTACH: i32 = 65;
const DBG_C_RS2_DETACH: i32 = 66;
/// rs2's own: a Win64 program's threads' CONTEXTs, watchpoints with 64-bit
/// addresses, and what kind of program a process runs.
#[cfg(target_arch = "x86_64")]
const DBG_C_RS2_READ_CONTEXT: i32 = 67;
#[cfg(target_arch = "x86_64")]
const DBG_C_RS2_WRITE_CONTEXT: i32 = 68;
const DBG_C_RS2_SET_WATCH: i32 = 69;
const DBG_C_RS2_BITS: i32 = 70;
const PAGE_NOACCESS: u32 = 0x01;

const DBG_N_SUCCESS: i32 = 0;
const DBG_N_ERROR: i32 = -1;
const DBG_N_PROC_TERM: i32 = -6;
const DBG_N_EXCEPTION: i32 = -7;
const DBG_N_MODULE_LOAD: i32 = -8;
const DBG_N_THREAD_TERM: i32 = -10;
const DBG_N_ASYNC_STOP: i32 = -11;
const DBG_N_WATCHPOINT: i32 = -14;
const DBG_N_THREAD_CREATE: i32 = -15;
const DBG_N_MODULE_FREE: i32 = -16;

const DBG_X_PRE_FIRST_CHANCE: u32 = 0;
const DBG_X_FIRST_CHANCE: u32 = 1;
const DBG_X_LAST_CHANCE: u32 = 2;
const DBG_L_386: u32 = 1;
const DBG_CO_387: u32 = 1;

const XCPT_CONTINUE_SEARCH: u32 = 0;
const XCPT_CONTINUE_EXECUTION: u32 = 0xffff_ffff;

/// Windows' debug events.
const EXCEPTION_DEBUG_EVENT: u32 = 1;
const CREATE_THREAD_DEBUG_EVENT: u32 = 2;
const CREATE_PROCESS_DEBUG_EVENT: u32 = 3;
const EXIT_THREAD_DEBUG_EVENT: u32 = 4;
const EXIT_PROCESS_DEBUG_EVENT: u32 = 5;
const LOAD_DLL_DEBUG_EVENT: u32 = 6;
const UNLOAD_DLL_DEBUG_EVENT: u32 = 7;
const OUTPUT_DEBUG_STRING_EVENT: u32 = 8;

const DBG_CONTINUE: u32 = 0x0001_0002;
const DBG_EXCEPTION_NOT_HANDLED: u32 = 0x8001_0001;

const STATUS_BREAKPOINT: u32 = 0x8000_0003;
const STATUS_SINGLE_STEP: u32 = 0x8000_0004;
const DBG_PRINTEXCEPTION_C: u32 = 0x4001_0006;

const ERROR_SEM_TIMEOUT: u32 = 121;
const ERROR_PARTIAL_COPY: u32 = 299;

/// A DEBUG_EVENT: code, process and thread IDs, and the union (84 bytes;
/// Win64's 160, at a multiple of 8).
pub type DebugEvent = [u32; EVENT_WORDS];
const EVENT_WORDS: usize = if cfg!(target_arch = "x86_64") { 44 } else { 24 };
const EVENT_UNION: usize = if cfg!(target_arch = "x86_64") { 4 } else { 3 };

/// A field of the union, aligned as C does.
#[derive(Clone, Copy)]
enum F {
    D(u32),
    /// A pointer, or a handle.
    P(usize),
    W(u16),
}
use F::{D, P, W};

/// An EXCEPTION_RECORD.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Record {
    code: u32,
    flags: u32,
    next: usize,
    addr: usize,
    n: u32,
    info: [usize; 15],
}

impl Record {
    fn new(code: u32, addr: usize) -> Record {
        Record { code, addr, ..Default::default() }
    }

    /// The EXCEPTION_DEBUG_EVENT with it.
    fn event(&self, pid: u32, tid: u32, first: bool) -> DebugEvent {
        let mut f = alloc::vec![D(self.code), D(self.flags), P(self.next), P(self.addr), D(self.n)];
        f.extend(self.info.iter().map(|&v| P(v)));
        f.push(D(first as u32));
        event(EXCEPTION_DEBUG_EVENT, pid, tid, &f)
    }

    fn read(pid: u32, at: u32) -> Record {
        let mut r = Record::default();
        let b = unsafe { core::slice::from_raw_parts_mut(&mut r as *mut _ as *mut u8, core::mem::size_of::<Record>()) };
        if !peek(pid, at, b) {
            return Record::default();
        }
        r.n = r.n.min(15);
        r
    }
}

struct Session {
    pid: u32,
    /// The process object (CreateProcess's handle has it too).
    process: Arc<Waitable>,
    /// The program's base and its entry point (the loader breakpoint).
    base: u32,
    entry: u32,
    /// PE modules reported: (module handle, base).
    modules: Vec<(u32, u32)>,
    /// Events not yet taken by WaitForDebugEvent.
    queue: VecDeque<DebugEvent>,
    /// The session waits for ContinueDebugEvent on this event semaphore
    /// (`delivered` is set while it does).
    cont: u32,
    delivered: bool,
    status: u32,
    /// The process has ended (EXIT_PROCESS_DEBUG_EVENT queued).
    ended: bool,
    /// Each thread's debug registers as the debugger set them.
    dregs: Vec<ThreadDr>,
    /// The watchpoints that stand for them, by debug register.
    watches: [Option<Watch>; 4],
    /// DebugBreakProcess asked for a break-in not yet reported.
    break_in: bool,
    /// The thread of the last event.
    last_tid: u32,
    /// Debug registers whose watchpoint fired at the last stop.
    fired: u8,
    /// TerminateProcess ended it with this code.
    killed: Option<u32>,
    /// The debugger took the program's access to pages away since the
    /// last event (VirtualProtectEx, PAGE_NOACCESS): it is stopping it.
    pausing: bool,
    /// DebugActiveProcess: the first notification (attaching gave it),
    /// and the attach breakpoint not yet reported.
    attached: Option<os2::UDb>,
    attach_break: bool,
    /// DebugActiveProcessStop: the session ends without an event.
    detached: bool,
    /// KERNEL32's image was reported (report_kernel32).
    kernel32: bool,
}

/// A thread's DR0-DR3, DR6 and DR7 (SetThreadContext's
/// CONTEXT_DEBUG_REGISTERS; DR6 as the last stop left it).
#[derive(Clone, Copy, Default)]
struct ThreadDr {
    tid: u32,
    dr: [usize; 4],
    dr6: u32,
    dr7: u32,
}

/// A DosDebug watchpoint for one debug register: address, length, R/W
/// bits (0 execute, 1 write, 3 read/write), and its handle (None: it
/// fired, and is set again before the debuggee goes on).
#[derive(Clone, Copy, PartialEq)]
struct Watch {
    addr: usize,
    len: u32,
    rw: u32,
    handle: Option<u32>,
}

/// A thread of a debuggee (a handle's object is one of these).
struct Remote {
    obj: Arc<Waitable>,
    pid: u32,
    tid: u32,
    suspended: u32,
    /// Its registers when last seen: a thread that ended still answers
    /// GetThreadContext with them (Windows reports EXIT_PROCESS from the
    /// last thread while it is there; Delphi clears its data breakpoints
    /// from that thread's context then).
    last: Option<Regs>,
}

static SESSIONS: Global<Vec<Session>> = Global::new(Vec::new());
static REMOTES: Global<Vec<Remote>> = Global::new(Vec::new());
/// Signalled when an event is queued (WaitForDebugEvent waits on it).
static READY: Global<Option<Arc<Waitable>>> = Global::new(None);

fn ready_obj() -> Arc<Waitable> {
    READY.with(|r| r.get_or_insert_with(|| Waitable::new(Kind::Event { manual: false, signaled: false })).clone())
}

fn session<R>(pid: u32, f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSIONS.with(|s| s.iter_mut().find(|x| x.pid == pid).map(f))
}

fn dos_debug(u: &mut os2::UDb) -> i32 {
    unsafe { os2::DosDebug(u) };
    u.cmd
}

fn udb(pid: u32, tid: u32, cmd: i32) -> os2::UDb {
    os2::UDb { pid, tid, cmd, ..Default::default() }
}

/// Read the debuggee's memory (all of it or nothing).
fn peek(pid: u32, addr: u32, buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    let mut u = udb(pid, 0, DBG_C_READ_MEM_BUF);
    u.addr = addr;
    u.buffer = buf.as_mut_ptr() as u32;
    u.len = buf.len() as u32;
    dos_debug(&mut u) == DBG_N_SUCCESS
}

fn poke(pid: u32, addr: u32, buf: &[u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    let mut u = udb(pid, 0, DBG_C_WRITE_MEM_BUF);
    u.addr = addr;
    u.buffer = buf.as_ptr() as u32;
    u.len = buf.len() as u32;
    dos_debug(&mut u) == DBG_N_SUCCESS
}

fn peek_u32(pid: u32, addr: u32) -> Option<u32> {
    let mut b = [0u8; 4];
    peek(pid, addr, &mut b).then(|| u32::from_le_bytes(b))
}

/// A module's base (its first object) and, for a PE module, its entry
/// point; None for a module that is not PE (rs2's own DLLs).
fn pe_module(pid: u32, hmte: u32) -> Option<(u32, u32)> {
    let mut u = udb(pid, 0, DBG_C_NUM_TO_ADDR);
    u.value = 1;
    u.mte = hmte;
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        return None;
    }
    let base = u.addr;
    let mut mz = [0u8; 2];
    if !peek(pid, base, &mut mz) || mz != *b"MZ" {
        return None;
    }
    let pe = base.wrapping_add(peek_u32(pid, base + 0x3c)?);
    if peek_u32(pid, pe)? != 0x4550 {
        return None;
    }
    let entry = peek_u32(pid, pe + 0x28)?;
    Some((base, if entry != 0 { base.wrapping_add(entry) } else { 0 }))
}

fn module_name(hmte: u32) -> Vec<u8> {
    let mut b = [0u8; 260];
    if unsafe { os2::DosQueryModuleName(hmte, 260, b.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    let n = b.iter().position(|&c| c == 0).unwrap_or(0);
    b[..n].to_vec()
}

/// lpImageName for a module's event: in the debuggee (stopped), below its
/// stack pointer, a pointer to the module's path, as Windows points at
/// the TEB's ArbitraryUserPointer; 0 if it cannot be written.
fn image_name(pid: u32, esp: usize, hmte: u32) -> usize {
    #[allow(unused_mut)]
    let mut name = module_name(hmte);
    // The DLLs debuggers look for by Windows' names (Win64's are PE files;
    // for the 32-bit ones see below).
    #[cfg(target_arch = "x86_64")]
    for (ours, theirs) in [(&b"\\W32KERN.DLL"[..], &b"\\KERNEL32.DLL"[..]), (b"\\W32NTDLL.DLL", b"\\NTDLL.DLL")] {
        if name.to_ascii_uppercase().ends_with(ours) {
            name.truncate(name.len() - ours.len());
            name.extend_from_slice(theirs);
            break;
        }
    }
    image_name_of(pid, esp, &name)
}

fn image_name_of(pid: u32, esp: usize, name: &[u8]) -> usize {
    if name.is_empty() || esp < 0x2000 {
        return 0;
    }
    let at = (esp - 0x1000) & !7;
    let mut b = (at + core::mem::size_of::<usize>()).to_le_bytes().to_vec();
    b.extend_from_slice(name);
    b.push(0);
    if poke(pid, at as u32, &b) { at } else { 0 }
}

// ---- KERNEL32 for debuggers ----
//
// rs2's KERNEL32 is W32KERN, an LX DLL: a debugger finds no PE image of
// it among the debuggee's modules. Debuggers look there for KERNEL32's
// exports (Delphi's evaluator has the debuggee call its VirtualAlloc for
// the memory its function calls use), so a session reports a PE image of
// KERNEL32 and NTDLL too (as Wine shows its built-in DLLs): headers and
// an export table of W32KERN's (W32NTDLL's) names at their addresses, in
// a buffer of W32KERN's data (at the same address in every process) that
// the debugger writes into the debuggee and into a file. (The 64-bit
// W32KERN and W32NTDLL are PE files, reported as every other.)

#[cfg(target_arch = "x86")]
use shadow::report_kernel32;
#[cfg(target_arch = "x86_64")]
fn report_kernel32(_pid: u32, _tid: u32) {}

#[cfg(target_arch = "x86")]
mod shadow {
    use super::*;

    const SHADOW_SIZE: usize = 0x8000;
    #[repr(C, align(4096))]
    struct Shadow(core::cell::UnsafeCell<[u8; SHADOW_SIZE]>);
    unsafe impl Sync for Shadow {}
    static KERNEL32_SHADOW: Shadow = Shadow(core::cell::UnsafeCell::new([0; SHADOW_SIZE]));
    static NTDLL_SHADOW: Shadow = Shadow(core::cell::UnsafeCell::new([0; SHADOW_SIZE]));
    /// Their lengths once built here (0: not yet).
    static SHADOW_LEN: Global<[usize; 2]> = Global::new([0; 2]);

    /// A system DLL debuggers look for, and the rs2 DLL that is it.
    struct SystemDll {
        buf: &'static Shadow,
        /// rs2's DLL, and its .def (the names it exports).
        module: &'static [u8],
        def: &'static str,
        /// The PE name in its export directory, and its file's name.
        name: &'static [u8],
        file: &'static [u8],
    }

    /// KERNEL32 (Delphi's evaluator has the debuggee call its VirtualAlloc)
    /// and NTDLL (its RtlUnwind, which the evaluator's call stub calls on NT).
    const SYSTEM_DLLS: [SystemDll; 2] = [
        SystemDll { buf: &NTDLL_SHADOW, module: b"W32NTDLL\0", def: include_str!("../../w32ntdll/exports.def"), name: b"ntdll.dll\0", file: b"NTDLL.DLL" },
        SystemDll { buf: &KERNEL32_SHADOW, module: b"W32KERN\0", def: include_str!("../exports.def"), name: b"KERNEL32.dll\0", file: b"KERNEL32.DLL" },
    ];

    /// The image of system DLL `k` (built in this process the first time):
    /// its address and bytes.
    fn shadow_image(k: usize) -> Option<(u32, &'static [u8])> {
        let d = &SYSTEM_DLLS[k];
        let base = d.buf.0.get() as u32;
        let buf = unsafe { &mut *d.buf.0.get() };
        let len = SHADOW_LEN.with(|l| l[k]);
        if len != 0 {
            return Some((base, &buf[..len]));
        }
        let mut hm = 0u32;
        if unsafe { os2::DosQueryModuleHandle(d.module.as_ptr(), &mut hm) } != 0 {
            return None;
        }
        // The names it exports (its .def), sorted as PE wants them.
        let mut exports: Vec<(&[u8], u32)> = Vec::new();
        for line in d.def.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let name = line.split(['=', ' ']).next().unwrap_or("").as_bytes();
            let z = crate::z(name);
            let mut p = 0usize;
            if !name.is_empty() && unsafe { os2::DosQueryProcAddr(hm, 0, z.as_ptr(), &mut p) } == 0 && p != 0 {
                exports.push((name, p as u32));
            }
        }
        exports.sort_by(|a, b| a.0.cmp(b.0));
        exports.dedup_by(|a, b| a.0 == b.0);
        let n = exports.len() as u32;
        let put32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let put16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        // DOS and PE headers, one section over the rest.
        buf[0] = b'M';
        buf[1] = b'Z';
        put32(buf, 0x3c, 0x40);
        buf[0x40..0x44].copy_from_slice(b"PE\0\0");
        put16(buf, 0x44, 0x14c);
        put16(buf, 0x46, 1);
        put16(buf, 0x54, 0xe0);
        put16(buf, 0x56, 0x2102);
        let opt = 0x58;
        put16(buf, opt, 0x10b);
        put32(buf, opt + 28, base);
        put32(buf, opt + 32, 0x200);
        put32(buf, opt + 36, 0x200);
        put16(buf, opt + 40, 4);
        put16(buf, opt + 48, 4);
        put32(buf, opt + 56, SHADOW_SIZE as u32);
        put32(buf, opt + 60, 0x400);
        put16(buf, opt + 68, 3);
        put32(buf, opt + 92, 16);
        let sect = opt + 0xe0;
        buf[sect..sect + 6].copy_from_slice(b".edata");
        put32(buf, sect + 8, SHADOW_SIZE as u32 - 0x400);
        put32(buf, sect + 12, 0x400);
        put32(buf, sect + 16, SHADOW_SIZE as u32 - 0x400);
        put32(buf, sect + 20, 0x400);
        put32(buf, sect + 36, 0x4000_0040);
        // The export directory, the DLL's name right after it, its tables,
        // the names.
        let dir = 0x400usize;
        let name_at = dir + 40;
        buf[name_at..name_at + d.name.len()].copy_from_slice(d.name);
        put32(buf, dir + 12, name_at as u32);
        let funcs = (name_at + d.name.len() + 3) & !3;
        let names = funcs + 4 * n as usize;
        let ords = names + 4 * n as usize;
        let mut at = ords + 2 * n as usize;
        put32(buf, dir + 16, 1);
        put32(buf, dir + 20, n);
        put32(buf, dir + 24, n);
        put32(buf, dir + 28, funcs as u32);
        put32(buf, dir + 32, names as u32);
        put32(buf, dir + 36, ords as u32);
        for (i, (name, addr)) in exports.iter().enumerate() {
            if at + name.len() + 1 > SHADOW_SIZE {
                return None;
            }
            put32(buf, funcs + 4 * i, addr.wrapping_sub(base));
            put32(buf, names + 4 * i, at as u32);
            put16(buf, ords + 2 * i, i as u16);
            buf[at..at + name.len()].copy_from_slice(name);
            buf[at + name.len()] = 0;
            at += name.len() + 1;
        }
        put32(buf, opt + 96, dir as u32);
        put32(buf, opt + 100, (at - dir) as u32);
        SHADOW_LEN.with(|l| l[k] = at);
        Some((base, &buf[..at]))
    }

    /// The image as a file too (`%TEMP%\RS2DBG\<name>`): Delphi's debugger
    /// takes a module without a file handle for the program's own.
    fn shadow_file(image: &[u8], file: &[u8]) -> Option<Vec<u8>> {
        let mut t = [0u8; 260];
        let n = unsafe { crate::file::GetTempPathA(260, t.as_mut_ptr()) } as usize;
        let mut dir = t[..n.min(260)].to_vec();
        if dir.is_empty() {
            dir.extend_from_slice(b"C:\\");
        }
        if !dir.ends_with(b"\\") {
            dir.push(b'\\');
        }
        dir.extend_from_slice(b"RS2DBG");
        crate::file::CreateDirectoryA(crate::z(&dir).as_ptr(), 0);
        let mut path = dir;
        path.push(b'\\');
        path.extend_from_slice(file);
        let z = crate::z(&path);
        // GENERIC_WRITE, FILE_SHARE_READ, CREATE_ALWAYS.
        let h = unsafe { crate::file::CreateFileA(z.as_ptr(), 0x4000_0000, 1, core::ptr::null(), 2, 0, 0) };
        if h as u32 == handles::INVALID_HANDLE_VALUE {
            return None;
        }
        let mut w = 0u32;
        let ok = unsafe { crate::file::WriteFile(h as u32, image.as_ptr(), image.len() as u32, &mut w, 0) } != 0 && w as usize == image.len();
        handles::CloseHandle(h as u32);
        ok.then_some(path)
    }

    /// Report NTDLL and KERNEL32 to the debugger (once a session), as
    /// Windows reports them first: each image written into the debuggee and
    /// to a file, then LOAD_DLL_DEBUG_EVENT.
    pub fn report_kernel32(pid: u32, tid: u32) {
        if session(pid, |s| core::mem::replace(&mut s.kernel32, true)) != Some(false) {
            return;
        }
        for k in 0..SYSTEM_DLLS.len() {
            let Some((base, image)) = shadow_image(k) else { continue };
            let mut done = 0u32;
            if unsafe { Rs2W32ProcessMemory(pid, base as usize, image.as_ptr() as usize, image.len() as u32, 1, &mut done) } != 0 {
                continue;
            }
            let Some(path) = shadow_file(image, SYSTEM_DLLS[k].file) else { continue };
            let z = crate::z(&path);
            // GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING.
            let file = unsafe { crate::file::CreateFileA(z.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
            let file = if file as u32 == handles::INVALID_HANDLE_VALUE { 0 } else { file };
            let esp = Regs::read(pid, tid).map_or(0, |r| r.sp());
            // Each name in its own place below the stack.
            let name = image_name_of(pid, esp.saturating_sub(0x200 * k), &path);
            deliver(pid, event(LOAD_DLL_DEBUG_EVENT, pid, tid, &[P(file as usize), P(base as usize), D(0), D(0), P(name), W(0)]));
        }
    }
}

/// A read handle to a module's file (the debugger closes it), or 0.
fn module_file(hmte: u32) -> u32 {
    let name = crate::z(&module_name(hmte));
    // GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING.
    let h = unsafe { crate::file::CreateFileA(name.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h as u32 == handles::INVALID_HANDLE_VALUE { 0 } else { h as u32 }
}

/// W32DBG=1 in the environment: the debug events and what is done about
/// them, on the serial log.
pub fn tracing() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static ON: AtomicU8 = AtomicU8::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(c"W32DBG".as_ptr() as *const u8, &mut p) } == 0 && !p.is_null() && unsafe { *p } != b'0';
        ON.store(on as u8, Relaxed);
    }
    ON.load(Relaxed) == 1
}

/// Is the process debugged by this one (its exit event not yet taken)?
pub fn debuggee(pid: u32) -> bool {
    session(pid, |_| ()).is_some()
}

/// A debuggee's thread as an object, if the process is one.
pub fn thread_object(pid: u32, tid: u32) -> Option<Arc<Waitable>> {
    session(pid, |_| ())?;
    let h = thread_handle(pid, tid);
    match handles::remove(h) {
        Some(Obj::Wait(w)) => Some(w),
        _ => None,
    }
}

/// The handle of a debuggee's thread (a new one each time), its object
/// made on first use.
fn thread_handle(pid: u32, tid: u32) -> u32 {
    let obj = REMOTES.with(|rs| {
        if let Some(r) = rs.iter().find(|r| r.pid == pid && r.tid == tid && !r.obj.read(|k| matches!(k, Kind::Thread { done: true, .. }))) {
            return r.obj.clone();
        }
        let o = Waitable::new(Kind::Thread { tid, done: false, code: STILL_ACTIVE });
        rs.push(Remote { obj: o.clone(), pid, tid, suspended: 0, last: None });
        o
    });
    handles::add(Obj::Wait(obj))
}

fn thread_ended(pid: u32, tid: u32, code: u32) {
    REMOTES.with(|rs| {
        for r in rs.iter().filter(|r| r.pid == pid && (tid == 0 || r.tid == tid)) {
            r.obj.update(|k| {
                if let Kind::Thread { done, code: c, .. } = k {
                    *done = true;
                    *c = code;
                }
            });
        }
        // Objects nobody holds any more go.
        rs.retain(|r| Arc::strong_count(&r.obj) > 1 || r.obj.read(|k| !matches!(k, Kind::Thread { done: true, .. })));
    });
}

/// Keep a thread's registers.
fn remember(pid: u32, tid: u32, u: &Regs) {
    REMOTES.with(|rs| {
        for r in rs.iter_mut().filter(|r| r.pid == pid && r.tid == tid) {
            r.last = Some(u.clone());
        }
    });
}

/// The registers last seen of a thread that ended.
fn last_seen(h: u32) -> Option<Regs> {
    let o = handles::waitable(h)?;
    if !o.read(|k| matches!(k, Kind::Thread { done: true, .. })) {
        return None;
    }
    REMOTES.with(|rs| rs.iter().find(|r| Arc::ptr_eq(&r.obj, &o)).map(|r| r.last.clone().unwrap_or_default()))
}

/// The debuggee thread behind a handle: (pid, tid).
pub fn remote_thread(h: u32) -> Option<(u32, u32)> {
    let o = handles::waitable(h)?;
    REMOTES.with(|rs| rs.iter().find(|r| Arc::ptr_eq(&r.obj, &o)).map(|r| (r.pid, r.tid)))
}

/// The process behind a handle: Some(0) for ourselves.
pub fn process_of(h: u32) -> Option<u32> {
    if h == CURRENT_PROCESS {
        return Some(0);
    }
    let o = handles::waitable(h)?;
    let pid = o.read(|k| if let Kind::Process { pid, .. } = k { Some(*pid) } else { None })?;
    Some(if pid == crate::process::GetCurrentProcessId() { 0 } else { pid })
}

// ---- The session ----

/// Can this process debug that one? A 32-bit program cannot debug a 64-bit
/// one, as on Windows; nor, here, the other way round.
pub fn supported(pid: u32) -> bool {
    let mut u = udb(pid, 0, DBG_C_RS2_BITS);
    dos_debug(&mut u) != DBG_N_SUCCESS || (u.value == 64) == cfg!(target_arch = "x86_64")
}

/// Start debugging a process just started traced: its session thread
/// connects to it. Returns the handle of its thread 1.
pub fn start(pid: u32, process: Arc<Waitable>) -> u32 {
    open_session(pid, process, None);
    thread_handle(pid, 1)
}

/// The session's state, and its thread.
fn open_session(pid: u32, process: Arc<Waitable>, attached: Option<os2::UDb>) {
    let mut sem = 0u32;
    unsafe { os2::DosCreateEventSem(core::ptr::null(), &mut sem, 0, 0) };
    SESSIONS.with(|s| {
        s.push(Session {
            pid,
            process,
            base: 0,
            entry: 0,
            modules: Vec::new(),
            queue: VecDeque::new(),
            cont: sem,
            delivered: false,
            status: DBG_CONTINUE,
            ended: false,
            dregs: Vec::new(),
            watches: [None; 4],
            break_in: false,
            last_tid: 1,
            fired: 0,
            killed: None,
            pausing: false,
            attach_break: attached.is_some(),
            attached,
            detached: false,
            kernel32: false,
        })
    });
    let mut t = 0u32;
    let entry: os2::ThreadFn = unsafe { core::mem::transmute(rs2_w32_debug_session as *const ()) };
    unsafe { os2::DosCreateThread(&mut t, entry, pid, 2, 0x1_0000) };
}

/// Queue an event and wait for its ContinueDebugEvent: the status.
fn deliver(pid: u32, ev: DebugEvent) -> u32 {
    if tracing() {
        crate::trace(alloc::format!("w32dbg: process {pid} thread {} event {} ({:X?})", ev[2], ev[0], &ev[EVENT_UNION..EVENT_UNION + 8]).as_bytes());
    }
    let sem = session(pid, |s| {
        s.queue.push_back(ev);
        s.delivered = true;
        s.last_tid = ev[2].max(1);
        s.pausing = false;
        s.cont
    });
    let Some(sem) = sem else { return DBG_CONTINUE };
    ready_obj().update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = true;
        }
    });
    loop {
        unsafe { os2::DosWaitEventSem(sem, 0xffff_ffff) };
        let mut n = 0;
        unsafe { os2::DosResetEventSem(sem, &mut n) };
        if let Some(st) = session(pid, |s| (!s.delivered).then_some(s.status)).flatten() {
            return st;
        }
        if session(pid, |_| ()).is_none() {
            return DBG_CONTINUE;
        }
    }
}

fn event(code: u32, pid: u32, tid: u32, info: &[F]) -> DebugEvent {
    let mut b: Vec<u8> = Vec::new();
    for f in info {
        let v = match *f {
            D(v) => v.to_le_bytes().to_vec(),
            P(v) => v.to_le_bytes().to_vec(),
            W(v) => v.to_le_bytes().to_vec(),
        };
        b.resize(b.len().next_multiple_of(v.len()), 0);
        b.extend(v);
    }
    b.resize(b.len().next_multiple_of(4), 0);
    let mut e = [0u32; EVENT_WORDS];
    e[0] = code;
    e[1] = pid;
    e[2] = tid;
    for (w, v) in e[EVENT_UNION..].iter_mut().zip(b.chunks_exact(4)) {
        *w = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
    }
    e
}

/// OS/2's exception codes and access kinds as NT's.
fn nt_code(code: u32) -> u32 {
    match code {
        0xC000_001C => 0xC000_001D,
        0xC000_009B => 0xC000_0094,
        0xC000_009C => 0xC000_0095,
        0xC000_009D => 0xC000_0096,
        0xC000_0094 => 0xC000_008D,
        0xC000_0095 => 0xC000_008E,
        0xC000_0096 => 0xC000_008F,
        0xC000_0097 => 0xC000_0090,
        0xC000_0098 => 0xC000_0091,
        0xC000_0099 => 0xC000_0092,
        0xC000_009A => 0xC000_0093,
        0xC000_009F => STATUS_BREAKPOINT,
        0xC000_00A0 => STATUS_SINGLE_STEP,
        0xC000_0093 => 0xC000_008C,
        0xC000_009E => 0x8000_0002,
        c => c,
    }
}

// The loader breakpoint's place: an INT 3 and a RET in this DLL (the same
// address in every process), as NTDLL's DbgBreakPoint.
core::arch::global_asm!(
    ".globl rs2_w32_loader_bp",
    "rs2_w32_loader_bp:",
    "int3",
    "ret",
);

unsafe extern "C" {
    fn rs2_w32_loader_bp();
}

fn loader_bp() -> usize {
    rs2_w32_loader_bp as *const () as usize
}

/// Start the thread at the loader breakpoint (an INT 3 and a RET), with
/// its first instruction to return to on its stack: it stops there, before
/// any code of the program, and goes on as from DbgBreakPoint.
fn enter_loader_bp(pid: u32, tid: u32, mut r: Regs) {
    let sp = r.sp().wrapping_sub(core::mem::size_of::<usize>());
    if poke(pid, sp as u32, &r.pc().to_le_bytes()) {
        r.set_sp(sp);
        r.set_pc(loader_bp());
        r.write(pid, tid);
    }
}

fn set_eip(pid: u32, tid: u32, eip: usize) {
    if let Some(mut r) = Regs::read(pid, tid) {
        r.set_pc(eip);
        r.write(pid, tid);
    }
}

/// The EXCEPTION_DEBUG_EVENT (or OUTPUT_DEBUG_STRING_EVENT: true) for a
/// DBG_N_Exception of the thread at `pc`, and its record.
fn exception_event(pid: u32, u: &os2::UDb, pc: usize) -> (DebugEvent, bool, Record) {
    let tid = u.tid;
    let chance = u.value;
    // (Of a Win64 program's exceptions in 32-bit code of PM's the kernel
    // has the address.)
    let here = if cfg!(target_arch = "x86_64") { pc } else { u.addr as usize };
    let rec = if chance == DBG_X_PRE_FIRST_CHANCE {
        // A breakpoint or single step: Buffer is the code.
        Record::new(nt_code(u.buffer), here)
    } else if (chance == DBG_X_FIRST_CHANCE || chance == DBG_X_LAST_CHANCE && cfg!(target_arch = "x86_64")) && u.len == 0 {
        // Rs2W32DebugRaise, and all of a Win64 program's: Windows'
        // EXCEPTION_RECORD.
        Record::read(pid, u.buffer)
    } else {
        // OS/2's EXCEPTIONREPORTRECORD (four parameters).
        let mut r = Record::new(u.buffer, here);
        let mut b = [0u8; 36];
        if u.len != 0 && peek(pid, u.buffer, &mut b) {
            let w = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
            r.code = w(0);
            r.addr = w(3) as usize;
            r.n = w(4).min(4);
            for i in 0..4 {
                r.info[i] = w(5 + i) as usize;
            }
        }
        if r.code == 0xC000_0005 {
            // XCPT_READ_ACCESS 1, WRITE 2, EXECUTE 4: NT's 0, 1, 8.
            r.info[0] = match r.info[0] {
                2 => 1,
                4 => 8,
                _ => 0,
            };
        }
        r.code = nt_code(r.code);
        r
    };
    if rec.code == DBG_PRINTEXCEPTION_C && rec.n >= 2 {
        // OutputDebugString: (length with the NUL, address).
        let ev = event(OUTPUT_DEBUG_STRING_EVENT, pid, tid, &[P(rec.info[1]), W(0), W(rec.info[0].min(0xffff) as u16)]);
        return (ev, true, rec);
    }
    // FirstChance: 1 for the first and the pre-first chances.
    (rec.event(pid, tid, chance <= DBG_X_FIRST_CHANCE), false, rec)
}

/// The session's thread (started as the kernel starts threads).
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
extern "C" fn rs2_w32_debug_session(pid: u32) {
    run_session(pid)
}

#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
extern "sysv64" fn rs2_w32_debug_session(pid: u32) {
    run_session(pid)
}

/// Connect, then one notification at a time.
fn run_session(pid: u32) {
    // Attached: the first notification is there already.
    let mut pending = session(pid, |s| s.attached.take()).flatten();
    let attached = pending.is_some();
    if !attached {
        let mut u = udb(pid, 0, DBG_C_CONNECT);
        u.value = DBG_L_386;
        if dos_debug(&mut u) != DBG_N_SUCCESS {
            end_session(pid, 0, true);
            return;
        }
    }
    let mut first = true;
    // The next command: Go, or Continue with an exception's verdict.
    let mut next = (DBG_C_GO, 0u32);
    // A breakpoint or single step passed on to the program: its first
    // chance report that follows is passed on too, unreported.
    let mut passed: Option<(u32, u32)> = None;
    loop {
        if session(pid, |s| s.detached) != Some(false) {
            // DebugActiveProcessStop (or the session is gone).
            close_session(pid);
            return;
        }
        if next.0 == DBG_C_GO && session(pid, |s| core::mem::take(&mut s.break_in)) == Some(true) {
            // A break-in asked for while the debuggee was stopped.
            let tid = session(pid, |s| s.last_tid).unwrap_or(1);
            break_in(pid, tid);
            continue;
        }
        let (n, u) = match pending.take() {
            Some(u) => (u.cmd, u),
            None => {
                let mut u = udb(pid, 0, next.0);
                u.value = next.1;
                (dos_debug(&mut u), u)
            }
        };
        next = (DBG_C_GO, 0);
        if session(pid, |s| s.detached) != Some(false) {
            close_session(pid);
            return;
        }
        // A notification has its thread's registers.
        let regs = if n != DBG_N_PROC_TERM && n != DBG_N_ERROR && u.tid != 0 { Regs::notified(pid, &u) } else { None };
        if let Some(r) = &regs {
            remember(pid, u.tid, r);
        }
        let (pc, sp, teb) = regs.as_ref().map_or((0, 0, 0), |r| (r.pc(), r.sp(), r.teb()));
        let tid = u.tid;
        match n {
            DBG_N_MODULE_LOAD => {
                let hmte = u.value;
                let pe = pe_module(pid, hmte);
                if first {
                    first = false;
                    let (base, entry) = pe.unwrap_or((0, 0));
                    session(pid, |s| {
                        s.base = base;
                        s.entry = entry;
                        s.modules.push((hmte, base));
                    });
                    let file = module_file(hmte);
                    let process = session(pid, |s| handles::add(Obj::Wait(s.process.clone()))).unwrap_or(0);
                    let thread = thread_handle(pid, tid.max(1));
                    let name = image_name(pid, sp, hmte);
                    // Windows' loader breakpoint: thread 1 starts on it,
                    // in a system DLL (no byte of the program changes),
                    // and stops there after the DLLs it imports are
                    // reported (each before its first instruction). One
                    // attached to runs on where it is.
                    if let (false, Some(r)) = (attached, regs) {
                        enter_loader_bp(pid, tid.max(1), r);
                    }
                    let h = |h: u32| P(h as usize);
                    let info = [h(file), h(process), h(thread), h(base), D(0), D(0), P(teb), h(entry), P(name), W(0)];
                    deliver(pid, event(CREATE_PROCESS_DEBUG_EVENT, pid, tid.max(1), &info));
                } else if let Some((base, _)) = pe {
                    session(pid, |s| s.modules.push((hmte, base)));
                    let file = module_file(hmte);
                    let name = image_name(pid, sp, hmte);
                    deliver(pid, event(LOAD_DLL_DEBUG_EVENT, pid, tid, &[P(file as usize), P(base as usize), D(0), D(0), P(name), W(0)]));
                }
            }
            DBG_N_MODULE_FREE => {
                let hmte = u.value;
                let base = session(pid, |s| {
                    let i = s.modules.iter().position(|m| m.0 == hmte)?;
                    Some(s.modules.remove(i).1)
                })
                .flatten();
                if let Some(base) = base {
                    deliver(pid, event(UNLOAD_DLL_DEBUG_EVENT, pid, tid, &[P(base as usize)]));
                }
            }
            DBG_N_THREAD_CREATE => {
                let h = thread_handle(pid, tid);
                deliver(pid, event(CREATE_THREAD_DEBUG_EVENT, pid, tid, &[P(h as usize), P(teb), P(pc)]));
            }
            DBG_N_THREAD_TERM => {
                thread_ended(pid, tid, 0);
                deliver(pid, event(EXIT_THREAD_DEBUG_EVENT, pid, tid, &[D(0)]));
            }
            DBG_N_PROC_TERM => {
                end_session(pid, u.value, false);
                return;
            }
            DBG_N_EXCEPTION | DBG_N_WATCHPOINT => {
                let (ev, output, rec) = if n == DBG_N_WATCHPOINT {
                    // A hardware breakpoint: the watchpoint is gone (they
                    // are one-shot); DR6 says which register fired.
                    let i = session(pid, |s| {
                        let i = s.watches.iter().position(|w| w.is_some_and(|w| w.handle == Some(u.index)))?;
                        if let Some(w) = s.watches[i].as_mut() {
                            w.handle = None;
                        }
                        s.fired |= 1 << i;
                        Some(i)
                    })
                    .flatten();
                    set_dr6(pid, tid, DR6_INIT | i.map_or(0, |i| 1 << i));
                    let here = if cfg!(target_arch = "x86_64") || u.addr == 0 { pc } else { u.addr as usize };
                    let rec = Record::new(STATUS_SINGLE_STEP, here);
                    (rec.event(pid, tid, true), false, rec)
                } else {
                    exception_event(pid, &u, pc)
                };
                let (code, addr) = (rec.code, rec.addr);
                // Its first chance after a pre-first chance passed on.
                if u.value == DBG_X_FIRST_CHANCE && passed.take() == Some((tid, code)) {
                    next = (DBG_C_CONTINUE, XCPT_CONTINUE_SEARCH);
                    continue;
                }
                passed = None;
                let pre = u.value == DBG_X_PRE_FIRST_CHANCE;
                if pre && code == STATUS_BREAKPOINT {
                    // As on Windows: EIP after the INT 3 (the loader
                    // breakpoint's goes on with its RET).
                    set_eip(pid, tid, addr.wrapping_add(1));
                    // KERNEL32 is reported before the loader breakpoint
                    // (the static DLLs are there by then).
                    if addr == loader_bp() {
                        report_kernel32(pid, tid);
                    }
                }
                if pre && code == STATUS_SINGLE_STEP {
                    // A trace step (TF): DR6's BS.
                    set_dr6(pid, tid, DR6_INIT | DR6_BS);
                }
                let st = deliver(pid, ev);
                // Watchpoints that fired are set again; one on the
                // instruction the thread resumes at does not fire at
                // once (RF), as on Windows.
                rearm(pid, tid);
                let handled = output || st != DBG_EXCEPTION_NOT_HANDLED;
                if !handled && pre {
                    passed = Some((tid, code));
                }
                next = (DBG_C_CONTINUE, if handled { XCPT_CONTINUE_EXECUTION } else { XCPT_CONTINUE_SEARCH });
            }
            DBG_N_ASYNC_STOP => {
                // DebugBreakProcess stopped it, or the attach is reported
                // (Windows' break-in after the attach's events).
                if attached {
                    report_kernel32(pid, tid.max(1));
                }
                if session(pid, |s| core::mem::take(&mut s.break_in) | core::mem::take(&mut s.attach_break)) == Some(true) {
                    break_in(pid, tid.max(1));
                }
            }
            DBG_N_ERROR => {
                // The debuggee is gone (or never was).
                end_session(pid, 0, true);
                return;
            }
            // DBG_N_Success, DBG_N_AsyncStop, an alias freed: go on.
            _ => {}
        }
    }
}

/// The process ended: EXIT_PROCESS_DEBUG_EVENT, and the session goes
/// once it is continued.
fn end_session(pid: u32, code: u32, gone: bool) {
    let _ = gone;
    // TerminateProcess's code, if it ended so.
    let code = session(pid, |s| s.killed).flatten().unwrap_or(code);
    thread_ended(pid, 0, code);
    deliver(pid, event(EXIT_PROCESS_DEBUG_EVENT, pid, 1, &[D(code)]));
    // Its handle is signalled once the debugger has continued that, as on
    // Windows: .NET's debugger stops taking events when it is.
    session(pid, |s| {
        s.process.update(|k| {
            if let Kind::Process { done, code: c, .. } = k {
                *done = true;
                *c = code;
            }
        });
    });
    let sem = SESSIONS.with(|s| {
        let i = s.iter().position(|x| x.pid == pid)?;
        Some(s.remove(i).cont)
    });
    if let Some(sem) = sem {
        unsafe { os2::DosCloseEventSem(sem) };
    }
}

// ---- Hardware breakpoints ----
//
// Windows' debug registers are per thread and stay set; DosDebug's
// watchpoints are per process and one-shot. A register enabled in any
// thread's DR7 is a watchpoint for the process (a debugger sets the same
// on all threads); one that fires is reported as EXCEPTION_SINGLE_STEP
// with its bit in the thread's DR6 and set again before the debuggee
// goes on.

/// DR6's bits that read as 1, and BS (a single step).
const DR6_INIT: u32 = 0xffff_0ff0;
const DR6_BS: u32 = 0x4000;
/// DosDebug's watchpoint scope (local) and types.
const WATCH_LOCAL: u32 = 2;
const WATCH_EXECUTE: u32 = 0x1_0000;
const WATCH_WRITE: u32 = 0x2_0000;
const WATCH_READ_WRITE: u32 = 0x3_0000;
const EFLAGS_RF: u32 = 0x1_0000;

fn thread_dr(pid: u32, tid: u32) -> ThreadDr {
    session(pid, |s| s.dregs.iter().find(|d| d.tid == tid).copied())
        .flatten()
        .unwrap_or(ThreadDr { tid, ..Default::default() })
}

fn set_dr6(pid: u32, tid: u32, dr6: u32) {
    session(pid, |s| match s.dregs.iter_mut().find(|d| d.tid == tid) {
        Some(d) => d.dr6 = dr6,
        None => s.dregs.push(ThreadDr { tid, dr6, ..Default::default() }),
    });
}

/// The watchpoint the threads' DR0-DR3 and DR7 ask for in register `i`.
fn wanted(dregs: &[ThreadDr], i: usize) -> Option<Watch> {
    let d = dregs.iter().rev().find(|d| d.dr7 & (3 << (2 * i)) != 0)?;
    let rw = d.dr7 >> (16 + 4 * i) & 3;
    let len = match d.dr7 >> (18 + 4 * i) & 3 {
        0 => 1,
        1 => 2,
        2 if cfg!(target_arch = "x86_64") => 8,
        _ => 4,
    };
    let len = if rw == 0 { 1 } else { len };
    // I/O breakpoints (R/W 10) are not there.
    (rw != 2).then_some(Watch { addr: d.dr[i] & !(len as usize - 1), len, rw, handle: None })
}

fn clear_watch(pid: u32, handle: u32) {
    let mut u = udb(pid, 0, DBG_C_CLEAR_WATCH);
    u.index = handle;
    dos_debug(&mut u);
}

fn set_watch(pid: u32, w: &Watch) -> Option<u32> {
    let mut u = udb(pid, 0, DBG_C_RS2_SET_WATCH);
    u.addr = w.addr as u32;
    u.buffer = (w.addr as u64 >> 32) as u32;
    u.len = w.len;
    u.value = WATCH_LOCAL
        | match w.rw {
            0 => WATCH_EXECUTE,
            1 => WATCH_WRITE,
            _ => WATCH_READ_WRITE,
        };
    (dos_debug(&mut u) == DBG_N_SUCCESS).then_some(u.index)
}

/// Make the process's watchpoints what the threads' debug registers ask
/// for (set, changed or cleared; those that fired set again).
fn sync_watches(pid: u32) {
    let Some((dregs, have)) = session(pid, |s| (s.dregs.clone(), s.watches)) else { return };
    let mut now = have;
    // Clear what changed first: the registers are shared with OS/2's
    // numbering, which hands out the first free one.
    for i in 0..4 {
        let want = wanted(&dregs, i);
        let same = match (have[i], want) {
            (Some(h), Some(w)) => h.addr == w.addr && h.len == w.len && h.rw == w.rw,
            (None, None) => true,
            _ => false,
        };
        if !same {
            if let Some(h) = have[i].and_then(|h| h.handle) {
                clear_watch(pid, h);
            }
            now[i] = None;
        }
    }
    for i in 0..4 {
        let Some(w) = wanted(&dregs, i) else { continue };
        if now[i].is_none_or(|h| h.handle.is_none()) {
            now[i] = Some(Watch { handle: set_watch(pid, &w), ..w });
        }
    }
    session(pid, |s| s.watches = now);
}

/// After a stop: set the watchpoints that fired again; if one of them
/// is an instruction breakpoint, the thread resumes with RF (it does not
/// fire on the instruction it is on).
fn rearm(pid: u32, tid: u32) {
    sync_watches(pid);
    let exec = session(pid, |s| {
        let fired = core::mem::take(&mut s.fired);
        (0..4).any(|i| fired & (1 << i) != 0 && s.watches[i].is_some_and(|w| w.rw == 0 && w.handle.is_some()))
    })
    .unwrap_or(false);
    if !exec {
        return;
    }
    if let Some(mut r) = Regs::read(pid, tid) {
        r.add_eflags(EFLAGS_RF);
        r.write(pid, tid);
    }
}

// ---- The debugger's calls ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitForDebugEvent(ev: *mut DebugEvent, ms: u32) -> i32 {
    if ev.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let start = crate::time::GetTickCount();
    let ready = ready_obj();
    loop {
        let got = SESSIONS.with(|s| s.iter_mut().find_map(|x| x.queue.pop_front()));
        if let Some(e) = got {
            unsafe { *ev = e };
            return TRUE;
        }
        let left = if ms == 0xffff_ffff {
            ms
        } else {
            let el = crate::time::GetTickCount().wrapping_sub(start);
            if el >= ms {
                return fail(ERROR_SEM_TIMEOUT, FALSE);
            }
            ms - el
        };
        crate::sync::wait(core::slice::from_ref(&ready), false, left);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ContinueDebugEvent(pid: u32, _tid: u32, status: u32) -> i32 {
    if tracing() {
        crate::trace(alloc::format!("w32dbg: continue process {pid}, {status:X}").as_bytes());
    }
    let sem = session(pid, |s| {
        if !s.delivered || !s.queue.is_empty() {
            return None;
        }
        s.delivered = false;
        s.status = status;
        Some(s.cont)
    })
    .flatten();
    match sem {
        Some(sem) => {
            unsafe { os2::DosPostEventSem(sem) };
            TRUE
        }
        None => fail(err::INVALID_PARAMETER, FALSE),
    }
}

/// Debug a process that runs: rs2's DosDebug RS2_ATTACH stops it and
/// reports what Windows does on an attach: CREATE_PROCESS_DEBUG_EVENT, a
/// LOAD_DLL_DEBUG_EVENT per PE DLL and CREATE_THREAD_DEBUG_EVENT per other
/// thread, then an EXCEPTION_BREAKPOINT (Windows' break-in thread; here
/// on one of its threads at the loader breakpoint's address).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugActiveProcess(pid: u32) -> i32 {
    if pid == 0 || pid == crate::process::GetCurrentProcessId() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if session(pid, |_| ()).is_some() {
        return fail(err::ACCESS_DENIED, FALSE);
    }
    if !supported(pid) {
        return fail(err::NOT_SUPPORTED, FALSE);
    }
    let mut u = udb(pid, 0, DBG_C_RS2_ATTACH);
    if dos_debug(&mut u) == DBG_N_ERROR {
        return fail(if u.value == 0 { err::INVALID_PARAMETER } else { u.value }, FALSE);
    }
    let process = Waitable::new(Kind::Process { pid, done: false, code: STILL_ACTIVE });
    if tracing() {
        crate::trace(alloc::format!("w32dbg: attached to process {pid}").as_bytes());
    }
    open_session(pid, process, Some(u));
    TRUE
}

/// Stop debugging a process attached to (or started): it runs on, its
/// session ends without an EXIT_PROCESS_DEBUG_EVENT.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugActiveProcessStop(pid: u32) -> i32 {
    if tracing() {
        crate::trace(alloc::format!("w32dbg: detach from process {pid}").as_bytes());
    }
    let sem = session(pid, |s| {
        s.detached = true;
        s.queue.clear();
        s.delivered = false;
        s.status = DBG_CONTINUE;
        s.cont
    });
    let Some(sem) = sem else { return fail(err::INVALID_PARAMETER, FALSE) };
    // The watchpoints go with the debugger.
    for i in 0..4 {
        if let Some(h) = session(pid, |s| s.watches[i].take()).flatten().and_then(|w| w.handle) {
            clear_watch(pid, h);
        }
    }
    let mut u = udb(pid, 0, DBG_C_RS2_DETACH);
    dos_debug(&mut u);
    unsafe { os2::DosPostEventSem(sem) };
    TRUE
}

/// A session that was detached ends: its state and its threads' handles
/// (which no longer name a debuggee's threads).
fn close_session(pid: u32) {
    REMOTES.with(|rs| rs.retain(|r| r.pid != pid));
    let sem = SESSIONS.with(|s| {
        let i = s.iter().position(|x| x.pid == pid)?;
        Some(s.remove(i).cont)
    });
    if let Some(sem) = sem {
        unsafe { os2::DosCloseEventSem(sem) };
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugSetProcessKillOnExit(_kill: i32) -> i32 {
    TRUE
}

/// Break into a debuggee: an EXCEPTION_BREAKPOINT soon after. Windows
/// starts a thread in it on DbgBreakPoint; here the debuggee is stopped
/// (DBG_C_Stop) and one of its threads reports the breakpoint at the
/// loader breakpoint's INT 3, its registers unchanged.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugBreakProcess(h: u32) -> i32 {
    let pid = match process_of(h) {
        Some(0) | None => return fail(err::INVALID_HANDLE, FALSE),
        Some(p) => p,
    };
    let stopped = session(pid, |s| {
        s.break_in = true;
        s.delivered
    });
    match stopped {
        None => fail(err::ACCESS_DENIED, FALSE),
        Some(true) => TRUE,
        Some(false) => {
            let mut u = udb(pid, 0, DBG_C_STOP);
            dos_debug(&mut u);
            TRUE
        }
    }
}

/// Report DebugBreakProcess's breakpoint on thread `tid`.
fn break_in(pid: u32, tid: u32) {
    let rec = Record { n: 1, ..Record::new(STATUS_BREAKPOINT, loader_bp()) };
    deliver(pid, rec.event(pid, tid, true));
    rearm(pid, tid);
}

/// End a debuggee (TerminateProcess on one): DBG_C_Term.
pub fn terminate(pid: u32, code: u32) -> bool {
    if session(pid, |s| s.killed = Some(code)).is_none() {
        return false;
    }
    let mut u = udb(pid, 0, DBG_C_TERM);
    dos_debug(&mut u);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadProcessMemory(h: u32, addr: usize, buf: *mut u8, n: usize, done: *mut usize) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let set = |d: u32| {
        if !done.is_null() {
            unsafe { *done = d as usize };
        }
    };
    if pid == 0 {
        if crate::mem::IsBadReadPtr(addr, n) != 0 {
            set(0);
            return fail(ERROR_PARTIAL_COPY, FALSE);
        }
        unsafe { core::ptr::copy(addr as *const u8, buf, n as usize) };
        set(n as u32);
        return TRUE;
    }
    other_process_memory(pid, addr, buf as usize, n as u32, false, set)
}

unsafe extern "C" {
    #[link_name = "RS2API.436"]
    fn Rs2W32ProcessMemory(pid: u32, addr: usize, buf: usize, cb: u32, write: u32, done: *mut u32) -> u32;
    #[link_name = "RS2API.437"]
    fn Rs2W32QueryMemEx(pid: u32, addr: u32, cb: *mut u32, flags: *mut u32) -> u32;
}

/// Read or write another process's memory, debugged or not (RS2API
/// 436): as far as its pages go.
fn other_process_memory(pid: u32, addr: usize, buf: usize, n: u32, write: bool, set: impl Fn(u32)) -> i32 {
    let mut got = 0u32;
    match unsafe { Rs2W32ProcessMemory(pid, addr, buf, n, write as u32, &mut got) } {
        0 => {
            set(n);
            TRUE
        }
        299 => {
            set(got);
            fail(ERROR_PARTIAL_COPY, FALSE)
        }
        303 => {
            set(0);
            fail(err::INVALID_HANDLE, FALSE)
        }
        _ => {
            set(0);
            fail(err::NOACCESS, FALSE)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProcessMemory(h: u32, addr: usize, buf: *const u8, n: usize, done: *mut usize) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let set = |d: u32| {
        if !done.is_null() {
            unsafe { *done = d as usize };
        }
    };
    if pid == 0 {
        if crate::mem::IsBadWritePtr(addr, n) != 0 {
            set(0);
            return fail(ERROR_PARTIAL_COPY, FALSE);
        }
        unsafe { core::ptr::copy(buf, addr as *mut u8, n as usize) };
        set(n as u32);
        return TRUE;
    }
    other_process_memory(pid, addr, buf as usize, n as u32, true, set)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushInstructionCache(_h: u32, _addr: usize, _n: usize) -> i32 {
    TRUE
}

/// A PE image: "MZ" and "PE" where its headers say, read by the kernel: a
/// thread may free the memory meanwhile (Oracle's installer crashed on
/// that, a new Java thread asking about the block above its stack).
pub fn pe_image(pid: u32, base: u32) -> bool {
    let mut mz = [0u8; 0x40];
    let mut got = 0;
    if unsafe { Rs2W32ProcessMemory(pid, base as usize, mz.as_mut_ptr() as usize, 0x40, 0, &mut got) } != 0 || &mz[..2] != b"MZ" {
        return false;
    }
    let at = u32::from_le_bytes(mz[0x3c..0x40].try_into().unwrap());
    let mut pe = [0u8; 4];
    let rc = unsafe { Rs2W32ProcessMemory(pid, base.wrapping_add(at) as usize, pe.as_mut_ptr() as usize, 4, 0, &mut got) };
    rc == 0 && pe == *b"PE\0\0"
}

/// VirtualQueryEx: another process's memory as its DosQueryMem has it
/// (RS2API 437).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualQueryEx(h: u32, addr: usize, info: *mut crate::mem::MemoryBasicInformation, len: usize) -> usize {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, 0) };
    if pid == 0 {
        return unsafe { crate::mem::VirtualQuery(addr, info, len) };
    }
    if (len as usize) < core::mem::size_of::<crate::mem::MemoryBasicInformation>() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    let query = |a: usize| {
        let a = u32::try_from(a).ok()?;
        let (mut size, mut flags) = (u32::MAX, 0u32);
        (unsafe { Rs2W32QueryMemEx(pid, a, &mut size, &mut flags) } == 0).then_some((size, flags))
    };
    if !crate::mem::describe(pid, addr, unsafe { &mut *info }, &query, &|base| u32::try_from(base).is_ok_and(|b| pe_image(pid, b))) {
        return fail(err::INVALID_PARAMETER, 0);
    }
    (core::mem::size_of::<crate::mem::MemoryBasicInformation>() as u32) as usize
}

/// VirtualProtectEx on a debuggee: PAGE_NOACCESS takes the program's
/// access to the pages away (its next touch is an access violation; Delphi
/// stops a running program so), anything else gives it back (rs2's
/// DosDebug RS2_PROTECT). A debugger's own reads and writes ignore the
/// protection, so other changes are not needed.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualProtectEx(h: u32, addr: usize, size: usize, prot: u32, old: *mut u32) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if pid == 0 {
        return unsafe { crate::mem::VirtualProtect(addr, size, prot, old) };
    }
    if old.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if prot & 0xff == PAGE_NOACCESS {
        session(pid, |s| s.pausing = true);
    }
    // (Above 4 GB pages have no such protection.)
    if addr as u64 > u32::MAX as u64 {
        unsafe { *old = 0x40 };
        return TRUE;
    }
    let mut u = udb(pid, 0, DBG_C_RS2_PROTECT);
    u.addr = addr as u32;
    u.len = size as u32;
    u.value = (prot & 0xff != PAGE_NOACCESS) as u32;
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        // Not debugged: WriteProcessMemory writes there as it is.
        let (mut n, mut f) = (u32::MAX, 0);
        if unsafe { Rs2W32QueryMemEx(pid, addr as u32, &mut n, &mut f) } != 0 || f & 0x10 == 0 {
            return fail(err::INVALID_ADDRESS, FALSE);
        }
        u.value = f;
    }
    // DosQueryMem's flags: PAG_READ 1, PAG_WRITE 2, PAG_EXECUTE 4.
    let f = u.value;
    unsafe {
        *old = match (f & 2 != 0, f & 4 != 0, f & 1 != 0) {
            (true, true, _) => 0x40,
            (true, false, _) => 0x04,
            (false, true, _) => 0x20,
            (false, false, true) => 0x02,
            _ => PAGE_NOACCESS,
        }
    };
    TRUE
}

// ---- Threads ----

/// A thread's debug registers as the debugger sets them.
fn set_drs(pid: u32, d: ThreadDr) {
    session(pid, |s| match s.dregs.iter_mut().find(|x| x.tid == d.tid) {
        Some(x) => *x = d,
        None => s.dregs.push(d),
    });
    sync_watches(pid);
}

use arch::Regs;
pub use arch::{get_context, set_context};

/// A debuggee thread's registers: DosDebug's uDB.
#[cfg(target_arch = "x86")]
mod arch {
    use super::*;

    #[derive(Clone, Default)]
    pub struct Regs(pub os2::UDb);

    impl Regs {
        pub fn read(pid: u32, tid: u32) -> Option<Regs> {
            let mut u = udb(pid, tid, DBG_C_READ_REG);
            (dos_debug(&mut u) == DBG_N_SUCCESS).then_some(Regs(u))
        }

        /// Those of the thread of a notification.
        pub fn notified(_pid: u32, u: &os2::UDb) -> Option<Regs> {
            Some(Regs(*u))
        }

        pub fn write(&mut self, pid: u32, tid: u32) {
            self.0.cmd = DBG_C_WRITE_REG;
            self.0.pid = pid;
            self.0.tid = tid;
            dos_debug(&mut self.0);
        }

        pub fn pc(&self) -> usize {
            self.0.eip as usize
        }

        pub fn sp(&self) -> usize {
            self.0.esp as usize
        }

        pub fn teb(&self) -> usize {
            self.0.segs[3].base as usize
        }

        pub fn set_pc(&mut self, v: usize) {
            self.0.eip = v as u32;
        }

        pub fn set_sp(&mut self, v: usize) {
            self.0.esp = v as u32;
        }

        pub fn add_eflags(&mut self, v: u32) {
            self.0.eflags |= v;
        }
    }

    /// CONTEXT (i386) offsets and flags.
    mod cx {
        pub const FLAGS: usize = 0x00;
        pub const DR0: usize = 0x04;
        pub const DR6: usize = 0x14;
        pub const DR7: usize = 0x18;
        pub const FLOAT: usize = 0x1c;
        pub const GS: usize = 0x8c;
        pub const FS: usize = 0x90;
        pub const ES: usize = 0x94;
        pub const DS: usize = 0x98;
        pub const EDI: usize = 0x9c;
        pub const ESI: usize = 0xa0;
        pub const EBX: usize = 0xa4;
        pub const EDX: usize = 0xa8;
        pub const ECX: usize = 0xac;
        pub const EAX: usize = 0xb0;
        pub const EBP: usize = 0xb4;
        pub const EIP: usize = 0xb8;
        pub const CS: usize = 0xbc;
        pub const EFLAGS: usize = 0xc0;
        pub const ESP: usize = 0xc4;
        pub const SS: usize = 0xc8;
        pub const CONTROL: u32 = 0x1_0001;
        pub const INTEGER: u32 = 0x1_0002;
        pub const SEGMENTS: u32 = 0x1_0004;
        pub const FLOATING_POINT: u32 = 0x1_0008;
        pub const DEBUG_REGISTERS: u32 = 0x1_0010;
    }

    unsafe fn put(ctx: *mut u8, o: usize, v: u32) {
        unsafe { (ctx.add(o) as *mut u32).write_unaligned(v) };
    }

    unsafe fn get(ctx: *const u8, o: usize) -> u32 {
        unsafe { (ctx.add(o) as *const u32).read_unaligned() }
    }

    /// GetThreadContext for a debuggee's thread (None: not one).
    pub unsafe fn get_context(h: u32, ctx: *mut u8) -> Option<i32> {
        let (pid, tid) = remote_thread(h)?;
        let (u, ended) = match Regs::read(pid, tid) {
            Some(r) => {
                remember(pid, tid, &r);
                (r.0, false)
            }
            // A thread that ended: its registers as last seen.
            None => match last_seen(h) {
                Some(l) => (l.0, true),
                None => return Some(fail(err::INVALID_HANDLE, FALSE)),
            },
        };
        let flags = unsafe { get(ctx, cx::FLAGS) };
        unsafe {
            if flags & cx::CONTROL == cx::CONTROL {
                put(ctx, cx::EBP, u.ebp);
                put(ctx, cx::EIP, u.eip);
                put(ctx, cx::CS, u.segs[0].sel as u32);
                put(ctx, cx::EFLAGS, u.eflags);
                put(ctx, cx::ESP, u.esp);
                put(ctx, cx::SS, u.segs[5].sel as u32);
            }
            if flags & cx::INTEGER == cx::INTEGER {
                put(ctx, cx::EDI, u.edi);
                put(ctx, cx::ESI, u.esi);
                put(ctx, cx::EBX, u.ebx);
                put(ctx, cx::EDX, u.edx);
                put(ctx, cx::ECX, u.ecx);
                put(ctx, cx::EAX, u.eax);
            }
            if flags & cx::SEGMENTS == cx::SEGMENTS {
                put(ctx, cx::GS, u.segs[4].sel as u32);
                put(ctx, cx::FS, u.segs[3].sel as u32);
                put(ctx, cx::ES, u.segs[2].sel as u32);
                put(ctx, cx::DS, u.segs[1].sel as u32);
            }
            if flags & cx::DEBUG_REGISTERS == cx::DEBUG_REGISTERS {
                let d = thread_dr(pid, tid);
                for i in 0..4 {
                    put(ctx, cx::DR0 + i * 4, d.dr[i] as u32);
                }
                put(ctx, cx::DR6, d.dr6);
                put(ctx, cx::DR7, d.dr7);
            }
            if flags & cx::FLOATING_POINT == cx::FLOATING_POINT && !ended {
                let mut f = [0u8; 108];
                let mut c = udb(pid, tid, DBG_C_READ_CO_REGS);
                c.value = DBG_CO_387;
                c.buffer = f.as_mut_ptr() as u32;
                c.len = 108;
                if dos_debug(&mut c) == DBG_N_SUCCESS {
                    core::ptr::copy_nonoverlapping(f.as_ptr(), ctx.add(cx::FLOAT), 108);
                    put(ctx, cx::FLOAT + 108, 0);
                }
            }
        }
        Some(TRUE)
    }

    /// SetThreadContext for a debuggee's thread (None: not one).
    pub unsafe fn set_context(h: u32, ctx: *const u8) -> Option<i32> {
        let (pid, tid) = remote_thread(h)?;
        let mut u = udb(pid, tid, DBG_C_READ_REG);
        if dos_debug(&mut u) != DBG_N_SUCCESS {
            // A thread that ended takes it and keeps nothing.
            return Some(if last_seen(h).is_some() { TRUE } else { fail(err::INVALID_HANDLE, FALSE) });
        }
        let flags = unsafe { get(ctx, cx::FLAGS) };
        unsafe {
            if flags & cx::CONTROL == cx::CONTROL {
                u.ebp = get(ctx, cx::EBP);
                u.eip = get(ctx, cx::EIP);
                u.eflags = get(ctx, cx::EFLAGS);
                u.esp = get(ctx, cx::ESP);
            }
            if flags & cx::INTEGER == cx::INTEGER {
                u.edi = get(ctx, cx::EDI);
                u.esi = get(ctx, cx::ESI);
                u.ebx = get(ctx, cx::EBX);
                u.edx = get(ctx, cx::EDX);
                u.ecx = get(ctx, cx::ECX);
                u.eax = get(ctx, cx::EAX);
            }
            if flags & cx::DEBUG_REGISTERS == cx::DEBUG_REGISTERS {
                let dr = core::array::from_fn(|i| get(ctx, cx::DR0 + i * 4) as usize);
                set_drs(pid, ThreadDr { tid, dr, dr6: get(ctx, cx::DR6), dr7: get(ctx, cx::DR7) });
            }
            if flags & cx::FLOATING_POINT == cx::FLOATING_POINT {
                let mut c = udb(pid, tid, DBG_C_WRITE_CO_REGS);
                c.value = DBG_CO_387;
                c.buffer = ctx.add(cx::FLOAT) as u32;
                c.len = 108;
                dos_debug(&mut c);
            }
        }
        // The registers are written back only when some were given: a
        // debugger sets the debug registers (Delphi's data breakpoints) of a
        // thread that runs, which must not get the registers read above back.
        if flags & (cx::CONTROL | cx::INTEGER) & 0xff == 0 {
            return Some(TRUE);
        }
        u.pid = pid;
        u.tid = tid;
        u.cmd = DBG_C_WRITE_REG;
        if dos_debug(&mut u) != DBG_N_SUCCESS {
            return Some(fail(err::ACCESS_DENIED, FALSE));
        }
        Some(TRUE)
    }
}

/// A debuggee thread's registers: a whole x64 CONTEXT, with its extended
/// part where the processor has AVX.
#[cfg(target_arch = "x86_64")]
mod arch {
    use super::*;
    use crate::xstate::{CopyContext, InitializeContext};

    const FLAGS: usize = 0x30;
    const EFLAGS: usize = 0x44;
    const DR0: usize = 0x48;
    const DR6: usize = 0x68;
    const DR7: usize = 0x70;
    const RSP: usize = 0x98;
    const RIP: usize = 0xf8;
    const AMD64: u32 = 0x10_0000;
    const CONTROL: u32 = 1;
    const DEBUG_REGISTERS: u32 = 0x10;
    /// CONTEXT_ALL without the debug registers, which the session keeps.
    const ALL: u32 = AMD64 | 0xf;
    const XSTATE: u32 = 0x40;

    #[derive(Clone)]
    #[repr(C, align(64))]
    struct Buffer([u8; 0x700]);

    #[derive(Clone)]
    pub struct Regs {
        cx: Buffer,
        teb: usize,
    }

    impl Default for Regs {
        fn default() -> Regs {
            let mut r = Regs { cx: Buffer([0; 0x700]), teb: 0 };
            // (At the buffer's start: it is aligned.)
            let (mut at, mut len) = (0usize, 0x700u32);
            let b = &mut r.cx.0 as *mut _ as usize;
            unsafe {
                if InitializeContext(b, ALL | XSTATE, &mut at, &mut len) == 0 {
                    len = 0x700;
                    InitializeContext(b, ALL, &mut at, &mut len);
                }
            }
            r
        }
    }

    impl Regs {
        fn at(&self) -> usize {
            &self.cx as *const _ as usize
        }

        fn get(&self, o: usize) -> usize {
            usize::from_le_bytes(self.cx.0[o..o + 8].try_into().unwrap())
        }

        fn put(&mut self, o: usize, v: usize) {
            self.cx.0[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }

        fn flags(&self) -> u32 {
            self.get(FLAGS) as u32
        }

        fn set_flags(&mut self, v: u32) {
            self.cx.0[FLAGS..FLAGS + 4].copy_from_slice(&v.to_le_bytes());
        }

        /// The command with the CONTEXT as its buffer (on the stack: a
        /// uDB's addresses have 32 bits).
        fn command(&mut self, pid: u32, tid: u32, cmd: i32) -> bool {
            let mut here = self.clone();
            let mut u = udb(pid, tid, cmd);
            u.buffer = here.at() as u32;
            if dos_debug(&mut u) != DBG_N_SUCCESS {
                return false;
            }
            here.teb = u.addr as usize;
            *self = here;
            true
        }

        pub fn read(pid: u32, tid: u32) -> Option<Regs> {
            let mut r = Regs::default();
            r.command(pid, tid, DBG_C_RS2_READ_CONTEXT).then_some(r)
        }

        pub fn notified(pid: u32, u: &os2::UDb) -> Option<Regs> {
            Regs::read(pid, u.tid)
        }

        /// The control registers go back.
        pub fn write(&mut self, pid: u32, tid: u32) {
            let f = self.flags();
            self.set_flags(AMD64 | CONTROL);
            self.command(pid, tid, DBG_C_RS2_WRITE_CONTEXT);
            self.set_flags(f);
        }

        pub fn pc(&self) -> usize {
            self.get(RIP)
        }

        pub fn sp(&self) -> usize {
            self.get(RSP)
        }

        pub fn teb(&self) -> usize {
            self.teb
        }

        pub fn set_pc(&mut self, v: usize) {
            self.put(RIP, v);
        }

        pub fn set_sp(&mut self, v: usize) {
            self.put(RSP, v);
        }

        pub fn add_eflags(&mut self, v: u32) {
            self.cx.0[EFLAGS + 2] |= (v >> 16) as u8;
            self.cx.0[EFLAGS + 1] |= (v >> 8) as u8;
            self.cx.0[EFLAGS] |= v as u8;
        }
    }

    /// GetThreadContext for a debuggee's thread (None: not one).
    pub unsafe fn get_context(h: u32, ctx: *mut u8) -> Option<i32> {
        let (pid, tid) = remote_thread(h)?;
        let mut r = match Regs::read(pid, tid) {
            Some(r) => {
                remember(pid, tid, &r);
                r
            }
            // A thread that ended: its registers as last seen.
            None => match last_seen(h) {
                Some(l) => l,
                None => return Some(fail(err::INVALID_HANDLE, FALSE)),
            },
        };
        let d = thread_dr(pid, tid);
        for i in 0..4 {
            r.put(DR0 + i * 8, d.dr[i]);
        }
        r.put(DR6, d.dr6 as usize);
        r.put(DR7, d.dr7 as usize);
        r.set_flags(r.flags() | DEBUG_REGISTERS);
        let want = unsafe { (ctx.add(FLAGS) as *const u32).read_unaligned() };
        Some(unsafe { CopyContext(ctx as usize, want, r.at()) })
    }

    /// SetThreadContext for a debuggee's thread (None: not one).
    pub unsafe fn set_context(h: u32, ctx: *const u8) -> Option<i32> {
        let (pid, tid) = remote_thread(h)?;
        if Regs::read(pid, tid).is_none() {
            // A thread that ended takes it and keeps nothing.
            return Some(if last_seen(h).is_some() { TRUE } else { fail(err::INVALID_HANDLE, FALSE) });
        }
        let flags = unsafe { (ctx.add(FLAGS) as *const u32).read_unaligned() };
        let mut r = Regs::default();
        let ext = r.flags() & flags & XSTATE;
        if unsafe { CopyContext(r.at(), flags, ctx as usize) } == 0 {
            return Some(FALSE);
        }
        if flags & DEBUG_REGISTERS != 0 {
            let dr = core::array::from_fn(|i| r.get(DR0 + i * 8));
            set_drs(pid, ThreadDr { tid, dr, dr6: r.get(DR6) as u32, dr7: r.get(DR7) as u32 });
        }
        // Only what was given is written (see the 32-bit one).
        if flags & 0xf == 0 && ext == 0 {
            return Some(TRUE);
        }
        r.set_flags(AMD64 | flags & 0xf | ext);
        if !r.command(pid, tid, DBG_C_RS2_WRITE_CONTEXT) {
            return Some(fail(err::ACCESS_DENIED, FALSE));
        }
        Some(TRUE)
    }
}

/// SuspendThread (`suspend`) or ResumeThread for a debuggee's thread:
/// the previous count (None: not one).
pub fn suspend(h: u32, suspend: bool) -> Option<u32> {
    let (pid, tid) = remote_thread(h)?;
    let o = handles::waitable(h)?;
    let (prev, now) = REMOTES.with(|rs| {
        let r = rs.iter_mut().find(|r| Arc::ptr_eq(&r.obj, &o))?;
        let prev = r.suspended;
        if suspend {
            r.suspended += 1;
        } else if r.suspended > 0 {
            r.suspended -= 1;
        }
        Some((prev, r.suspended))
    })?;
    if (suspend && prev == 0) || (!suspend && prev == 1 && now == 0) {
        let mut u = udb(pid, tid, if suspend { DBG_C_FREEZE } else { DBG_C_RESUME });
        dos_debug(&mut u);
        if !suspend && session(pid, |s| s.pausing) == Some(true) {
            wake(pid, tid);
        }
    }
    Some(prev)
}

unsafe extern "C" {
    #[link_name = "PMWIN.702"]
    fn WinBeginEnumWindows(h: u32) -> u32;
    #[link_name = "PMWIN.756"]
    fn WinGetNextWindow(henum: u32) -> u32;
    #[link_name = "PMWIN.737"]
    fn WinEndEnumWindows(henum: u32) -> u32;
    #[link_name = "PMWIN.838"]
    fn WinQueryWindowProcess(h: u32, pid: *mut u32, tid: *mut u32) -> u32;
    #[link_name = "PMWIN.899"]
    fn WinWindowFromID(h: u32, id: u32) -> u32;
    #[link_name = "PMWIN.919"]
    fn WinPostMsg(h: u32, m: u32, a: u32, b: u32) -> u32;
}

/// A debugger stopping a running program (Delphi's Pause) takes its
/// code's access away and resumes its threads, then posts a message to
/// each thread's windows (EnumThreadWindows) so one waiting in GetMessage
/// runs into its code. A debuggee's windows are not the debugger's
/// here, nor are its thread IDs unique: the thread gets a WM_NULL from
/// W32KERN when it is resumed (W32USER's posted messages, on the client
/// of one of its top-level windows).
fn wake(pid: u32, tid: u32) {
    const HWND_DESKTOP: u32 = 1;
    const FID_CLIENT: u32 = 0x8008;
    const POSTED_NULL: u32 = 0x0001_0000;
    let e = unsafe { WinBeginEnumWindows(HWND_DESKTOP) };
    if e == 0 {
        return;
    }
    loop {
        let w = unsafe { WinGetNextWindow(e) };
        if w == 0 {
            break;
        }
        let (mut p, mut t) = (0u32, 0u32);
        if unsafe { WinQueryWindowProcess(w, &mut p, &mut t) } == 0 || p != pid || t != tid {
            continue;
        }
        let client = unsafe { WinWindowFromID(w, FID_CLIENT) };
        if unsafe { WinPostMsg(if client != 0 { client } else { w }, POSTED_NULL, 0, 0) } != 0 {
            break;
        }
    }
    unsafe { WinEndEnumWindows(e) };
}

/// GetThreadSelectorEntry: the descriptor of one of the thread's
/// selectors (CS, DS, ES, FS, GS, SS).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadSelectorEntry(h: u32, sel: u32, entry: *mut u8) -> i32 {
    let regs = match remote_thread(h) {
        Some((pid, tid)) => {
            let mut u = udb(pid, tid, DBG_C_READ_REG);
            (dos_debug(&mut u) == DBG_N_SUCCESS).then_some(u)
        }
        None => None,
    };
    let Some(u) = regs else { return fail(err::NOT_SUPPORTED, FALSE) };
    let Some(s) = u.segs.iter().find(|s| s.sel as u32 & !3 == sel & !3 && s.sel != 0) else {
        return fail(err::INVALID_PARAMETER, FALSE);
    };
    // The limit in the descriptor's units.
    let (lim, gran) = if s.lim > 0xf_ffff { (s.lim >> 12, 0x80u8) } else { (s.lim, 0) };
    let b = [
        lim as u8,
        (lim >> 8) as u8,
        s.base as u8,
        (s.base >> 8) as u8,
        (s.base >> 16) as u8,
        s.acc,
        ((lim >> 16) as u8 & 0xf) | (s.atr & 0x70) | gran,
        (s.base >> 24) as u8,
    ];
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), entry, 8) };
    TRUE
}

// ---- The debuggee's side ----

unsafe extern "C" {
    #[link_name = "RS2API.435"]
    fn Rs2W32DebugRaise(rec: *const Record) -> u32;
}

/// OutputDebugString in a debuggee: OUTPUT_DEBUG_STRING_EVENT (Windows'
/// DBG_PRINTEXCEPTION_C). False when no debugger took it.
pub fn output_string(s: *const u8, len: u32) -> bool {
    let mut rec = Record { n: 2, ..Record::new(DBG_PRINTEXCEPTION_C, 0) };
    rec.info[0] = len as usize + 1;
    rec.info[1] = s as usize;
    unsafe { Rs2W32DebugRaise(&rec) != 0 }
}
