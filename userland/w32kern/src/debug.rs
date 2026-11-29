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
const DBG_C_FREEZE: i32 = 11;
const DBG_C_RESUME: i32 = 12;
const DBG_C_NUM_TO_ADDR: i32 = 13;
const DBG_C_READ_CO_REGS: i32 = 14;
const DBG_C_WRITE_CO_REGS: i32 = 15;
const DBG_C_CONNECT: i32 = 21;
const DBG_C_READ_MEM_BUF: i32 = 22;
const DBG_C_WRITE_MEM_BUF: i32 = 23;
const DBG_C_CONTINUE: i32 = 27;
const DBG_C_ADDR_TO_OBJECT: i32 = 28;

const DBG_N_SUCCESS: i32 = 0;
const DBG_N_ERROR: i32 = -1;
const DBG_N_PROC_TERM: i32 = -6;
const DBG_N_EXCEPTION: i32 = -7;
const DBG_N_MODULE_LOAD: i32 = -8;
const DBG_N_THREAD_TERM: i32 = -10;
const DBG_N_WATCHPOINT: i32 = -14;
const DBG_N_THREAD_CREATE: i32 = -15;
const DBG_N_MODULE_FREE: i32 = -16;

const DBG_X_PRE_FIRST_CHANCE: u32 = 0;
const DBG_X_FIRST_CHANCE: u32 = 1;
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

/// A DEBUG_EVENT: code, process and thread IDs, and the union (84 bytes).
pub type DebugEvent = [u32; 24];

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
}

/// A thread of a debuggee (a handle's object is one of these).
struct Remote {
    obj: Arc<Waitable>,
    pid: u32,
    tid: u32,
    suspended: u32,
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
fn image_name(pid: u32, esp: u32, hmte: u32) -> u32 {
    let name = module_name(hmte);
    if name.is_empty() || esp < 0x2000 {
        return 0;
    }
    let at = (esp - 0x1000) & !3;
    let mut b = (at + 4).to_le_bytes().to_vec();
    b.extend_from_slice(&name);
    b.push(0);
    if poke(pid, at, &b) { at } else { 0 }
}

/// A read handle to a module's file (the debugger closes it), or 0.
fn module_file(hmte: u32) -> u32 {
    let name = crate::z(&module_name(hmte));
    // GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING.
    let h = unsafe { crate::file::CreateFileA(name.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h == handles::INVALID_HANDLE_VALUE { 0 } else { h }
}

/// The handle of a debuggee's thread (a new one each time), its object
/// made on first use.
fn thread_handle(pid: u32, tid: u32) -> u32 {
    let obj = REMOTES.with(|rs| {
        if let Some(r) = rs.iter().find(|r| r.pid == pid && r.tid == tid && !r.obj.read(|k| matches!(k, Kind::Thread { done: true, .. }))) {
            return r.obj.clone();
        }
        let o = Waitable::new(Kind::Thread { tid, done: false, code: STILL_ACTIVE });
        rs.push(Remote { obj: o.clone(), pid, tid, suspended: 0 });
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

/// The debuggee thread behind a handle: (pid, tid).
pub fn remote_thread(h: u32) -> Option<(u32, u32)> {
    let o = handles::waitable(h)?;
    REMOTES.with(|rs| rs.iter().find(|r| Arc::ptr_eq(&r.obj, &o)).map(|r| (r.pid, r.tid)))
}

/// The process behind a handle: Some(0) for ourselves.
fn process_of(h: u32) -> Option<u32> {
    if h == CURRENT_PROCESS {
        return Some(0);
    }
    let o = handles::waitable(h)?;
    let pid = o.read(|k| if let Kind::Process { pid, .. } = k { Some(*pid) } else { None })?;
    Some(if pid == crate::process::GetCurrentProcessId() { 0 } else { pid })
}

// ---- The session ----

/// Start debugging a process just started traced: its session thread
/// connects to it. Returns the handle of its thread 1.
pub fn start(pid: u32, process: Arc<Waitable>) -> u32 {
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
        })
    });
    let h = thread_handle(pid, 1);
    let mut t = 0u32;
    let entry: os2::ThreadFn = unsafe { core::mem::transmute(rs2_w32_debug_session as *const ()) };
    unsafe { os2::DosCreateThread(&mut t, entry, pid, 2, 0x1_0000) };
    h
}

/// Queue an event and wait for its ContinueDebugEvent: the status.
fn deliver(pid: u32, ev: DebugEvent) -> u32 {
    let sem = session(pid, |s| {
        s.queue.push_back(ev);
        s.delivered = true;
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

fn event(code: u32, pid: u32, tid: u32, info: &[u32]) -> DebugEvent {
    let mut e = [0u32; 24];
    e[0] = code;
    e[1] = pid;
    e[2] = tid;
    for (i, v) in info.iter().take(21).enumerate() {
        e[3 + i] = *v;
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

fn loader_bp() -> u32 {
    rs2_w32_loader_bp as *const () as u32
}

/// Start the thread at the loader breakpoint (`bp`, an INT 3 and a RET),
/// with its first instruction (`entry`) to return to on its stack: it
/// stops there, before any code of the program, and goes on as from
/// DbgBreakPoint.
fn enter_loader_bp(pid: u32, tid: u32, entry: u32, bp: u32) {
    let mut u = udb(pid, tid, DBG_C_READ_REG);
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        return;
    }
    let esp = u.esp.wrapping_sub(4);
    if !poke(pid, esp, &entry.to_le_bytes()) {
        return;
    }
    u.esp = esp;
    u.eip = bp;
    u.cmd = DBG_C_WRITE_REG;
    u.pid = pid;
    u.tid = tid;
    dos_debug(&mut u);
}

fn set_eip(pid: u32, tid: u32, eip: u32) {
    let mut u = udb(pid, tid, DBG_C_READ_REG);
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        return;
    }
    u.eip = eip;
    u.cmd = DBG_C_WRITE_REG;
    u.pid = pid;
    u.tid = tid;
    dos_debug(&mut u);
}

/// The EXCEPTION_DEBUG_EVENT (or OUTPUT_DEBUG_STRING_EVENT) for a
/// DBG_N_Exception; None for the loader breakpoint's own handling.
fn exception_event(pid: u32, u: &os2::UDb) -> (DebugEvent, bool) {
    let tid = u.tid;
    let chance = u.value;
    let mut rec = [0u32; 21];
    let software = chance == DBG_X_FIRST_CHANCE && u.len == 0;
    if chance == DBG_X_PRE_FIRST_CHANCE {
        // A breakpoint or single step: Buffer is the code.
        rec[0] = nt_code(u.buffer);
        rec[3] = u.addr;
    } else if software {
        // Rs2W32DebugRaise: Windows' EXCEPTION_RECORD.
        let mut b = [0u8; 80];
        if peek(pid, u.buffer, &mut b) {
            for (i, r) in rec.iter_mut().take(20).enumerate() {
                *r = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
            }
        }
        rec[4] = rec[4].min(15);
    } else {
        // OS/2's EXCEPTIONREPORTRECORD (four parameters).
        let mut b = [0u8; 36];
        if u.len != 0 && peek(pid, u.buffer, &mut b) {
            for (i, r) in rec.iter_mut().take(9).enumerate() {
                *r = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
            }
            rec[4] = rec[4].min(4);
        } else {
            rec[0] = u.buffer;
            rec[3] = u.addr;
        }
        let os2 = rec[0];
        rec[0] = nt_code(os2);
        if os2 == 0xC000_0005 {
            // XCPT_READ_ACCESS 1, WRITE 2, EXECUTE 4: NT's 0, 1, 8.
            rec[5] = match rec[5] {
                2 => 1,
                4 => 8,
                _ => 0,
            };
        }
        rec[1] = 0;
        rec[2] = 0;
    }
    if rec[0] == DBG_PRINTEXCEPTION_C && rec[4] >= 2 {
        // OutputDebugString: (length with the NUL, address).
        let len = rec[5].min(0xffff);
        return (event(OUTPUT_DEBUG_STRING_EVENT, pid, tid, &[rec[6], 0 | (len << 16)]), true);
    }
    // FirstChance: 1 for the first and the pre-first chances.
    rec[20] = (chance <= DBG_X_FIRST_CHANCE) as u32;
    let _ = software;
    (event(EXCEPTION_DEBUG_EVENT, pid, tid, &rec), false)
}

/// The session's thread: connect, then one notification at a time.
#[unsafe(no_mangle)]
extern "C" fn rs2_w32_debug_session(pid: u32) {
    let mut u = udb(pid, 0, DBG_C_CONNECT);
    u.value = DBG_L_386;
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        end_session(pid, 0, true);
        return;
    }
    let mut first = true;
    // The next command: Go, or Continue with an exception's verdict.
    let mut next = (DBG_C_GO, 0u32);
    // A breakpoint or single step passed on to the program: its first
    // chance report that follows is passed on too, unreported.
    let mut passed: Option<(u32, u32)> = None;
    loop {
        let mut u = udb(pid, 0, next.0);
        u.value = next.1;
        let n = dos_debug(&mut u);
        next = (DBG_C_GO, 0);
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
                    let teb = u.segs[3].base;
                    let name = image_name(pid, u.esp, hmte);
                    // Windows' loader breakpoint: thread 1 starts on it,
                    // in a system DLL (no byte of the program changes),
                    // and stops there after the DLLs it imports are
                    // reported (each before its first instruction).
                    enter_loader_bp(pid, tid.max(1), u.eip, loader_bp());
                    deliver(pid, event(CREATE_PROCESS_DEBUG_EVENT, pid, tid.max(1), &[file, process, thread, base, 0, 0, teb, entry, name, 0]));
                } else if let Some((base, _)) = pe {
                    session(pid, |s| s.modules.push((hmte, base)));
                    let file = module_file(hmte);
                    let name = image_name(pid, u.esp, hmte);
                    deliver(pid, event(LOAD_DLL_DEBUG_EVENT, pid, tid, &[file, base, 0, 0, name, 0]));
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
                    deliver(pid, event(UNLOAD_DLL_DEBUG_EVENT, pid, tid, &[base]));
                }
            }
            DBG_N_THREAD_CREATE => {
                let h = thread_handle(pid, tid);
                deliver(pid, event(CREATE_THREAD_DEBUG_EVENT, pid, tid, &[h, u.segs[3].base, u.eip]));
            }
            DBG_N_THREAD_TERM => {
                thread_ended(pid, tid, 0);
                deliver(pid, event(EXIT_THREAD_DEBUG_EVENT, pid, tid, &[0]));
            }
            DBG_N_PROC_TERM => {
                end_session(pid, u.value, false);
                return;
            }
            DBG_N_EXCEPTION | DBG_N_WATCHPOINT => {
                let (ev, output) = if n == DBG_N_WATCHPOINT {
                    let mut rec = [0u32; 21];
                    rec[0] = STATUS_SINGLE_STEP;
                    rec[3] = u.eip;
                    rec[20] = 1;
                    (event(EXCEPTION_DEBUG_EVENT, pid, tid, &rec), false)
                } else {
                    exception_event(pid, &u)
                };
                let code = ev[3];
                let addr = ev[6];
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
                }
                let st = deliver(pid, ev);
                let handled = output || st != DBG_EXCEPTION_NOT_HANDLED;
                if !handled && pre {
                    passed = Some((tid, code));
                }
                next = (DBG_C_CONTINUE, if handled { XCPT_CONTINUE_EXECUTION } else { XCPT_CONTINUE_SEARCH });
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
    thread_ended(pid, 0, code);
    session(pid, |s| {
        s.process.update(|k| {
            if let Kind::Process { done, code: c, .. } = k {
                *done = true;
                *c = code;
            }
        });
    });
    deliver(pid, event(EXIT_PROCESS_DEBUG_EVENT, pid, 1, &[code]));
    let sem = SESSIONS.with(|s| {
        let i = s.iter().position(|x| x.pid == pid)?;
        Some(s.remove(i).cont)
    });
    if let Some(sem) = sem {
        unsafe { os2::DosCloseEventSem(sem) };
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

/// Attaching to a running process: OS/2 debugs only what it started
/// traced.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugActiveProcess(_pid: u32) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugActiveProcessStop(_pid: u32) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugSetProcessKillOnExit(_kill: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugBreakProcess(_h: u32) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

/// End a debuggee (TerminateProcess on one): DBG_C_Term.
pub fn terminate(pid: u32) -> bool {
    if session(pid, |_| ()).is_none() {
        return false;
    }
    let mut u = udb(pid, 0, DBG_C_TERM);
    dos_debug(&mut u);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadProcessMemory(h: u32, addr: u32, buf: *mut u8, n: u32, done: *mut u32) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let set = |d: u32| {
        if !done.is_null() {
            unsafe { *done = d };
        }
    };
    if pid == 0 {
        if crate::mem::IsBadReadPtr(addr, n) != 0 {
            set(0);
            return fail(ERROR_PARTIAL_COPY, FALSE);
        }
        unsafe { core::ptr::copy(addr as *const u8, buf, n as usize) };
        set(n);
        return TRUE;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(buf, n as usize) };
    if peek(pid, addr, out) {
        set(n);
        return TRUE;
    }
    // Page by page, as far as it goes.
    let mut got = 0u32;
    while got < n {
        let a = addr.wrapping_add(got);
        let k = (0x1000 - (a & 0xfff)).min(n - got);
        if !peek(pid, a, &mut out[got as usize..(got + k) as usize]) {
            break;
        }
        got += k;
    }
    set(got);
    fail(ERROR_PARTIAL_COPY, FALSE)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProcessMemory(h: u32, addr: u32, buf: *const u8, n: u32, done: *mut u32) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let set = |d: u32| {
        if !done.is_null() {
            unsafe { *done = d };
        }
    };
    if pid == 0 {
        if crate::mem::IsBadWritePtr(addr, n) != 0 {
            set(0);
            return fail(ERROR_PARTIAL_COPY, FALSE);
        }
        unsafe { core::ptr::copy(buf, addr as *mut u8, n as usize) };
        set(n);
        return TRUE;
    }
    if poke(pid, addr, unsafe { core::slice::from_raw_parts(buf, n as usize) }) {
        set(n);
        TRUE
    } else {
        set(0);
        fail(ERROR_PARTIAL_COPY, FALSE)
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushInstructionCache(_h: u32, _addr: u32, _n: u32) -> i32 {
    TRUE
}

/// VirtualQueryEx: another process's memory as DosDebug sees it: a
/// module's object, else a page that reads (committed) or not (free).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualQueryEx(h: u32, addr: u32, info: *mut crate::mem::MemoryBasicInformation, len: u32) -> u32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, 0) };
    if pid == 0 {
        return unsafe { crate::mem::VirtualQuery(addr, info, len) };
    }
    if (len as usize) < core::mem::size_of::<crate::mem::MemoryBasicInformation>() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    let page = addr & !0xfff;
    let m = unsafe { &mut *info };
    let mut u = udb(pid, 0, DBG_C_ADDR_TO_OBJECT);
    u.addr = addr;
    if dos_debug(&mut u) == DBG_N_SUCCESS {
        // OBJ_READ 1, OBJ_WRITE 2, OBJ_EXEC 4.
        let prot = match (u.value & 2 != 0, u.value & 4 != 0) {
            (true, true) => 0x40,
            (true, false) => 0x04,
            (false, true) => 0x20,
            (false, false) => 0x02,
        };
        let base = pe_module(pid, u.mte).map_or(u.buffer, |m| m.0);
        m.base = page;
        m.allocation_base = base;
        m.allocation_protect = prot;
        m.region_size = (u.buffer.wrapping_add(u.len).next_multiple_of(0x1000)).wrapping_sub(page).max(0x1000);
        m.state = 0x1000;
        m.protect = prot;
        m.ty = 0x100_0000;
    } else {
        let mut b = [0u8; 1];
        let readable = peek(pid, page, &mut b);
        m.base = page;
        m.allocation_base = if readable { page } else { 0 };
        m.allocation_protect = if readable { 0x04 } else { 0 };
        m.region_size = 0x1000;
        m.state = if readable { 0x1000 } else { 0x1_0000 };
        m.protect = if readable { 0x04 } else { 0x01 };
        m.ty = if readable { 0x2_0000 } else { 0 };
    }
    core::mem::size_of::<crate::mem::MemoryBasicInformation>() as u32
}

/// VirtualProtectEx: a debugger's writes ignore the protection, so
/// another process's pages need no change.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualProtectEx(h: u32, addr: u32, size: u32, prot: u32, old: *mut u32) -> i32 {
    let Some(pid) = process_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if pid == 0 {
        return unsafe { crate::mem::VirtualProtect(addr, size, prot, old) };
    }
    if !old.is_null() {
        unsafe { *old = 0x40 };
    }
    TRUE
}

// ---- Threads ----

/// CONTEXT (i386) offsets and flags.
mod cx {
    pub const FLAGS: usize = 0x00;
    pub const DR0: usize = 0x04;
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
    let mut u = udb(pid, tid, DBG_C_READ_REG);
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        return Some(fail(err::INVALID_HANDLE, FALSE));
    }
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
            for i in 0..6 {
                put(ctx, cx::DR0 + i * 4, 0);
            }
        }
        if flags & cx::FLOATING_POINT == cx::FLOATING_POINT {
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
        return Some(fail(err::INVALID_HANDLE, FALSE));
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
        if flags & cx::FLOATING_POINT == cx::FLOATING_POINT {
            let mut c = udb(pid, tid, DBG_C_WRITE_CO_REGS);
            c.value = DBG_CO_387;
            c.buffer = ctx.add(cx::FLOAT) as u32;
            c.len = 108;
            dos_debug(&mut c);
        }
    }
    u.pid = pid;
    u.tid = tid;
    u.cmd = DBG_C_WRITE_REG;
    if dos_debug(&mut u) != DBG_N_SUCCESS {
        return Some(fail(err::ACCESS_DENIED, FALSE));
    }
    Some(TRUE)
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
    }
    Some(prev)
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
    fn Rs2W32DebugRaise(rec: *const u32) -> u32;
}

/// OutputDebugString in a debuggee: OUTPUT_DEBUG_STRING_EVENT (Windows'
/// DBG_PRINTEXCEPTION_C). False when no debugger took it.
pub fn output_string(s: *const u8, len: u32) -> bool {
    let mut rec = [0u32; 20];
    rec[0] = DBG_PRINTEXCEPTION_C;
    rec[4] = 2;
    rec[5] = len + 1;
    rec[6] = s as u32;
    unsafe { Rs2W32DebugRaise(rec.as_ptr()) != 0 }
}
