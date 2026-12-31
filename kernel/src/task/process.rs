//! Processes.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::thread::Thread;
use super::{sched, WaitQueue};
use crate::arch::gdt::{TEB_SEL, TIB_SEL, USER_CS, USER_DS};
use crate::arch::idt::TrapFrame;
use crate::fs::Handle;
use crate::loader::{self, Module};
use crate::sync::SpinLock;
use crate::vm::{self, pag, AddressSpace, SegKind};

/// The size of a 64-bit program's first stack.
const STACK64: u32 = 0x40_0000;

/// Offsets in the per-process information area.
pub mod info {
    /// Process information block.
    pub const PIB: u32 = 0;
    /// Thread information blocks: TIB at `TIB0 + n * TIB_STRIDE`, TIB2 at
    /// `+ TIB2`.
    pub const TIB0: u32 = 0x100;
    pub const TIB_STRIDE: u32 = 0x40;
    pub const TIB2: u32 = 0x20;
    pub const MAX_THREADS: u32 = 0x3fc;
    /// Local information segment (16-bit), in its own tile.
    pub const LINFOSEG: u32 = 0x1_0000;
    /// Thread-local memory page (the running thread's copy).
    pub const TLS: u32 = 0x1_8000;
    pub const SIZE: u32 = 0x2_0000;
}

/// Address of every process's information area: the same in all
/// processes (each has its own pages there), reserved in the shared
/// arena at the first process. DOSCALLS exports the local information
/// segment's selector as a constant (DosLocalInfo, ordinal 216) that
/// shared DLL code such as kLIBC's LIBCN0 turns into a flat pointer, so
/// it cannot depend on the program's layout.
pub fn info_base() -> u32 {
    static BASE: SpinLock<u32> = SpinLock::new(0);
    let mut b = BASE.lock();
    if *b == 0 {
        *b = vm::reserve_shared(info::SIZE, None).expect("process information area");
    }
    *b
}

/// The 64-bit process information area (docs/API64.md): PIB at 0, the
/// TIB of thread n at `TIB64_0 + n * TIB_STRIDE` (its TIB2 is the 32-bit
/// TIB's). At one address in every 64-bit process, as [`info_base`].
pub fn info64_base() -> u32 {
    static BASE: SpinLock<u32> = SpinLock::new(0);
    let mut b = BASE.lock();
    if *b == 0 {
        *b = vm::reserve_shared(INFO64_SIZE, None).expect("64-bit process information area");
    }
    *b
}

pub const TIB64_0: u32 = 0x100;

/// Thread `tid`'s 64-bit TIB: exception chain (empty: -1), stack base,
/// stack limit, TIB2 (the 32-bit TIB's), version, ordinal.
fn write_tib64(sp: &mut AddressSpace, tid: u32, stack_bottom: u32, stack_top: u32, tib2: u32, ordinal: u32) {
    let at = info64_base() + TIB64_0 + tid * info::TIB_STRIDE;
    write_u64s(sp, at, &[u64::MAX, stack_bottom as u64, stack_top as u64, tib2 as u64]);
    write_u32s(sp, at + 32, &[20, ordinal]);
}
pub const INFO64_SIZE: u32 = 0x2_0000;

fn write_u64s(space: &mut AddressSpace, at: u32, v: &[u64]) {
    let mut b = Vec::with_capacity(v.len() * 8);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    space.poke_bytes(at, &b);
}

/// Why and how a process ended (for DosCWait / DosWaitChild).
#[derive(Clone, Copy, Debug)]
pub struct ExitInfo {
    /// TC_EXIT 0, TC_HARDERROR 1, TC_TRAP 2, TC_KILLPROCESS 3.
    pub cause: u32,
    pub code: u32,
}

pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub space: SpinLock<AddressSpace>,
    /// The address space's page tables, LDT and CPU mask, for context
    /// switches (which must not take the space lock: a CPU holding it may
    /// be waiting for this one to acknowledge a TLB shootdown).
    pub cr3: u64,
    pub ldt_base: u64,
    pub cpus: Arc<AtomicU64>,
    /// Processor time its threads used, ended ones too, in time-stamp
    /// counts (api/procinfo.rs), and when it started: microseconds since
    /// boot.
    pub cpu: Arc<AtomicU64>,
    pub started: u64,
    /// The same as a time of day: milliseconds since 1970 (UTC), as the
    /// clock was then, so that it never changes.
    pub started_utc: u64,
    /// Per-CPU page tables for thread-local memory, once it is used.
    pub tlm: crate::sync::Once<crate::mm::tlm::Tlm>,
    /// The program ([`Process::exe`]); a stand-in once the process ended.
    module: SpinLock<Arc<Module>>,
    pub threads: SpinLock<Vec<Arc<Thread>>>,
    next_tid: AtomicU32,
    pub handles: SpinLock<Vec<Option<Handle>>>,
    /// Handle slots marked OPEN_FLAGS_NOINHERIT (a per-handle property).
    pub noinherit: SpinLock<alloc::collections::BTreeSet<u32>>,
    /// Linear addresses of the environment and command line.
    pub env: u32,
    pub cmdline: u32,
    pub info: u32,
    /// Current drive (0 = A:) and current directory per drive (no drive
    /// letter, no leading backslash).
    pub cwd: SpinLock<(u8, [String; 26])>,
    pub exit: SpinLock<Option<ExitInfo>>,
    pub exit_waiters: WaitQueue,
    /// Everything the process had is gone (its files are closed).
    pub finished: AtomicBool,
    /// Woken when a child of this process ends.
    pub child_waiters: WaitQueue,
    /// Woken when one of this process's threads ends, resumes or the
    /// critical section is released.
    pub thread_waiters: WaitQueue,
    /// BeginLIBPATH, EndLIBPATH, LIBPATHSTRICT.
    pub ext_libpath: SpinLock<(String, String, bool)>,
    /// DosSetVerify. (Kept only: the drivers report failed writes.)
    pub verify: AtomicU32,
    /// DLLs with per-process initialisation that have run it here.
    pub inited: SpinLock<Vec<u16>>,
    /// Exit list routines: (order, address, 16-bit).
    pub exitlist: SpinLock<Vec<(u8, u32, bool)>>,
    /// Thread running the exit list (0 = none) and whether it should
    /// proceed to the next routine at its next return to user mode.
    pub exitlist_tid: AtomicU32,
    pub exitlist_next: core::sync::atomic::AtomicBool,
    /// DLL termination routines have been started (process end).
    pub terms_started: core::sync::atomic::AtomicBool,
    /// Critical section owner (tid, 0 = none) and nesting count.
    pub critsec: SpinLock<(u32, u32)>,
    /// Started with EXEC_ASYNC: nobody will collect the result.
    pub detached: core::sync::atomic::AtomicBool,
    /// Its DosExecPgm(EXEC_SYNC) was interrupted: the caller has neither
    /// its result nor its process id, so nobody will collect it either.
    pub abandoned: core::sync::atomic::AtomicBool,
    /// A detached process (EXEC_BACKGROUND, `DETACH`), or one it started:
    /// it has no session of its own in front.
    pub background: core::sync::atomic::AtomicBool,
    /// The I/O ports it may use (a driver process), else null; and all the
    /// maps it has had: another CPU may still be reading the one before.
    pub io_map: core::sync::atomic::AtomicPtr<crate::arch::gdt::IoMap>,
    io_maps: SpinLock<Vec<alloc::boxed::Box<crate::arch::gdt::IoMap>>>,
    /// STARTDATA PgmControl (SSF_CONTROL_MAXIMIZE / MINIMIZE) of the
    /// session it leads, until PM takes it for its first main window
    /// (Rs2TakeStartControl).
    pub start_control: AtomicU32,
    /// Modules loaded with DosLoadModule (with use counts).
    pub loaded: SpinLock<Vec<(Arc<Module>, u32)>>,
    /// Logical video buffer (VioGetBuf), 0 if none.
    pub lvb: SpinLock<u32>,
    /// Session (screen group) the process belongs to.
    pub session: AtomicU32,
    /// Signal waiting for delivery to thread 1.
    pub pending_signal: SpinLock<Option<u32>>,
    /// Rs2ChildSignal: thread 1 gets an exception when a child whose result
    /// can be collected ends; and one that has ended since.
    pub child_signal: AtomicBool,
    pub child_ended: AtomicBool,
    /// 16-bit signal handlers: (far handler, action) per signal number.
    pub signals: SpinLock<[(u32, u32); 8]>,
    /// Open directory searches (DosFindFirst handles).
    /// Each search has its own lock: DosFindNext fills the caller's buffer
    /// (reading EAs from the disk) with it, DosFindClose takes it out of
    /// the table meanwhile.
    pub searches: SpinLock<alloc::collections::BTreeMap<u32, Arc<crate::sync::Mutex<crate::api::file::Search>>>>,
    /// XCPT_SIGNAL kinds delivered and not yet acknowledged (bit per
    /// 16-bit signal number): further ones wait.
    pub sig_held: AtomicU32,
    /// DosSetSignalExceptionFocus nesting.
    pub sig_focus: AtomicU32,
    /// Thread-local memory dwords in use (bit mask).
    pub tls_used: SpinLock<[u64; TLS_DWORDS64 / 64]>,
    /// File handle limit (DosSetMaxFH / DosSetRelMaxFH).
    pub max_fh: AtomicU32,
    /// Win16 interrupt handler (16:16), 0 if none (api/win16.rs).
    pub win16_int: AtomicU32,
    /// The process debugging this Windows task (RS2API 423), 0 if none.
    pub win16_debugger: AtomicU32,
    /// Under DosDebug control (api/debug.rs).
    pub debugged: core::sync::atomic::AtomicBool,
    /// Its watchpoints' debug registers: DR0-DR3 and DR7 (0: none), loaded
    /// whenever one of its threads runs (api/debug.rs).
    pub dregs: [AtomicU64; 4],
    pub dr7: AtomicU32,
    /// A Win32 program (docs/WIN32.md): its Win32 area, the PEB in the
    /// first page and the TEB of thread n in page n (0: not Win32).
    pub w32: AtomicU32,
    /// W32NTDLL's exception dispatcher (Rs2W32Init), 0 until set.
    pub w32_dispatch: AtomicU32,
    /// A Win64 program (docs/WIN64.md): its Win64 area, the PEB in the
    /// first page, then two pages for each thread's TEB (0: not Win64).
    /// Its dispatcher is `w32_dispatch` too.
    pub w64: AtomicU32,
    /// A 32-bit program that loaded 64-bit DLLs (Rs2LoadModule64): it has
    /// the 64-bit PIB and TIBs too.
    pub host64: AtomicBool,
}

/// The Win32 area of a Win32 process: the PEB, then a TEB per thread.
pub const W32_AREA: u32 = (info::MAX_THREADS + 1) * vm::PAGE;

/// The Win64 area of a Win64 process.
pub const W64_AREA: u32 = (1 + 2 * info::MAX_THREADS) * vm::PAGE;

/// The TEB of thread `tid` in the Win64 area at `w64`. (Two pages: the
/// TLS slots begin at 0x1480.)
pub fn teb64(w64: u32, tid: u32) -> u32 {
    w64 + vm::PAGE * (2 * tid - 1)
}

/// The 64-bit PEB's fields.
pub mod peb64 {
    pub const BEING_DEBUGGED: u32 = 0x02;
    pub const IMAGE_BASE: u32 = 0x10;
    pub const NUMBER_OF_PROCESSORS: u32 = 0xb8;
    /// Major, minor version, build (and in the high word the service
    /// pack), platform.
    pub const OS_MAJOR: u32 = 0x118;
}

/// The 64-bit TEB's fields.
pub mod teb64 {
    pub const STACK_BASE: u32 = 0x08;
    pub const STACK_LIMIT: u32 = 0x10;
    pub const SELF: u32 = 0x30;
    pub const CLIENT_PID: u32 = 0x40;
    pub const CLIENT_TID: u32 = 0x48;
    pub const PEB: u32 = 0x60;
    pub const DEALLOCATION_STACK: u32 = 0x1478;
}

/// PEB fields rs2's kernel fills in (the rest is W32NTDLL's).
pub mod peb {
    pub const BEING_DEBUGGED: u32 = 0x02;
    pub const IMAGE_BASE: u32 = 0x08;
    pub const NUMBER_OF_PROCESSORS: u32 = 0x64;
    pub const OS_MAJOR: u32 = 0xa4;
    pub const OS_MINOR: u32 = 0xa8;
    pub const OS_BUILD: u32 = 0xac;
    pub const OS_PLATFORM: u32 = 0xb0;
}

/// TEB fields.
pub mod teb {
    pub const EXCEPTION_LIST: u32 = 0x00;
    pub const STACK_BASE: u32 = 0x04;
    pub const STACK_LIMIT: u32 = 0x08;
    /// SubSystemTib in Windows; OS/2's tib_ptib2 here, so that the TEB is
    /// the thread's OS/2 TIB too (rs2's DLLs it calls read it).
    pub const TIB2: u32 = 0x0c;
    pub const VERSION: u32 = 0x10;
    pub const ORDINAL: u32 = 0x14;
    pub const SELF: u32 = 0x18;
    pub const CLIENT_PID: u32 = 0x20;
    pub const CLIENT_TID: u32 = 0x24;
    pub const PEB: u32 = 0x30;
    pub const DEALLOCATION_STACK: u32 = 0xe0c;
}

/// Thread-local memory: dwords per thread (in the process information area).
pub const TLS_DWORDS: usize = 32;
/// 64-bit callers get dwords after those, up to this one: each DLL with
/// Rust's std takes one (docs/STD64.md).
pub const TLS_DWORDS64: usize = 1024;

static NEXT_PID: AtomicU32 = AtomicU32::new(1);

/// Process objects not yet freed (leak checks: a reaped process must go).
pub static LIVE: AtomicU32 = AtomicU32::new(0);

impl Process {
    /// Let its code in ring 3 use these I/O ports (first, how many) and no
    /// others. A thread of its that runs just now has them once it has been
    /// switched to or [`Process::load_ports`] ran.
    pub fn allow_ports(&self, ranges: &[(u16, u16)]) {
        let mut m = crate::arch::gdt::IoMap::new(ranges);
        let at: *mut _ = &mut *m;
        self.io_maps.lock().push(m);
        self.io_map.store(if ranges.is_empty() { core::ptr::null_mut() } else { at }, Ordering::Release);
    }

    /// Have this CPU, which runs one of its threads, allow its ports.
    pub fn load_ports(&self) {
        crate::arch::without_interrupts(|| crate::arch::gdt::set_ports(self.io_map.load(Ordering::Acquire)));
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}
static PROCESSES: SpinLock<Vec<Arc<Process>>> = SpinLock::new(Vec::new());

pub fn by_pid(pid: u32) -> Option<Arc<Process>> {
    PROCESSES.lock().iter().find(|p| p.pid == pid).cloned()
}

pub fn all() -> Vec<Arc<Process>> {
    PROCESSES.lock().clone()
}

/// The process list, unless another CPU holds it (debug dumps).
pub fn try_all() -> Option<Vec<Arc<Process>>> {
    PROCESSES.try_lock().map(|g| g.clone())
}

/// Build the environment block: `VAR=VALUE\0...\0` followed by the command
/// line `program\0arguments\0\0`. Returns the block and the offset of the
/// command line.
fn env_block(env: &[String], path: &str, program: &str, args: &str) -> (Vec<u8>, u32) {
    let mut b = Vec::new();
    // The strings hold one char per byte (Ctx::read_str).
    let put = |b: &mut Vec<u8>, s: &str| b.extend(s.chars().map(|c| c as u8));
    for e in env {
        put(&mut b, e);
        b.push(0);
    }
    if env.is_empty() {
        b.push(0);
    }
    b.push(0);
    // OS/2 puts the program's full path between the environment and the
    // command line; CMD.EXE finds the end of the environment by walking
    // back over it from the command line.
    put(&mut b, path);
    b.push(0);
    let cmd = b.len() as u32;
    put(&mut b, program);
    b.push(0);
    // The arguments may be several strings (NUL-separated), as the
    // caller of DosExecPgm gave them.
    put(&mut b, args);
    b.push(0);
    b.push(0);
    (b, cmd)
}

pub struct ExecParams<'a> {
    pub path: &'a str,
    /// Program name as given (argv[0]).
    pub program: &'a str,
    pub args: &'a str,
    pub env: Vec<String>,
    pub parent: Option<Arc<Process>>,
    pub handles: Vec<Option<Handle>>,
    pub detached: bool,
    /// Session to run in.
    pub session: u32,
    /// Started under DosDebug control (EXEC_TRACE, TraceOpt): thread 1
    /// waits for its debugger before its first instruction.
    pub traced: bool,
}

/// What a new process object is made from.
struct Made {
    pid: u32,
    ppid: u32,
    space: AddressSpace,
    exe: Arc<Module>,
    handles: Vec<Option<Handle>>,
    env: u32,
    cmdline: u32,
    info: u32,
    cwd: (u8, [String; 26]),
    parent: Option<Arc<Process>>,
    session: u32,
    detached: bool,
    traced: bool,
    w32: u32,
    w64: u32,
}

fn make(m: Made) -> Arc<Process> {
    LIVE.fetch_add(1, Ordering::Relaxed);
    let proc = Arc::new(Process {
        pid: m.pid,
        ppid: m.ppid,
        cr3: m.space.root,
        ldt_base: m.space.ldt.as_ptr() as u64,
        cpus: m.space.cpus.clone(),
        cpu: Arc::new(AtomicU64::new(0)),
        started: crate::rtc::mono_scaled(1_000_000),
        started_utc: crate::rtc::utc_ms(),
        tlm: crate::sync::Once::new(),
        space: SpinLock::new(m.space),
        module: SpinLock::new(m.exe),
        threads: SpinLock::new(Vec::new()),
        next_tid: AtomicU32::new(1),
        handles: SpinLock::new(m.handles),
        noinherit: SpinLock::new(alloc::collections::BTreeSet::new()),
        env: m.env,
        cmdline: m.cmdline,
        info: m.info,
        cwd: SpinLock::new(m.cwd),
        exit: SpinLock::new(None),
        exit_waiters: WaitQueue::new(),
        finished: AtomicBool::new(false),
        child_waiters: WaitQueue::new(),
        thread_waiters: WaitQueue::new(),
        critsec: SpinLock::new((0, 0)),
        inited: SpinLock::new(Vec::new()),
        ext_libpath: SpinLock::new(match &m.parent {
            Some(q) => q.ext_libpath.lock().clone(),
            None => (String::new(), String::new(), false),
        }),
        verify: AtomicU32::new(m.parent.as_ref().map_or(0, |q| q.verify.load(Ordering::Relaxed))),
        exitlist: SpinLock::new(Vec::new()),
        exitlist_tid: AtomicU32::new(0),
        exitlist_next: core::sync::atomic::AtomicBool::new(false),
        terms_started: core::sync::atomic::AtomicBool::new(false),
        detached: core::sync::atomic::AtomicBool::new(m.detached),
        abandoned: core::sync::atomic::AtomicBool::new(false),
        background: core::sync::atomic::AtomicBool::new(false),
        io_map: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
        io_maps: SpinLock::new(Vec::new()),
        start_control: AtomicU32::new(0),
        loaded: SpinLock::new(Vec::new()),
        searches: SpinLock::new(alloc::collections::BTreeMap::new()),
        lvb: SpinLock::new(0),
        session: AtomicU32::new(m.session),
        signals: SpinLock::new([(0, 0); 8]),
        pending_signal: SpinLock::new(None),
        child_signal: AtomicBool::new(false),
        child_ended: AtomicBool::new(false),
        sig_held: AtomicU32::new(0),
        sig_focus: AtomicU32::new(0),
        tls_used: SpinLock::new([0; TLS_DWORDS64 / 64]),
        max_fh: AtomicU32::new(match &m.parent {
            Some(q) => q.max_fh.load(Ordering::Relaxed),
            None => 20,
        }),
        win16_int: AtomicU32::new(0),
        win16_debugger: AtomicU32::new(0),
        debugged: core::sync::atomic::AtomicBool::new(m.traced),
        dregs: [const { AtomicU64::new(0) }; 4],
        dr7: AtomicU32::new(0),
        w32: AtomicU32::new(m.w32),
        w32_dispatch: AtomicU32::new(0),
        w64: AtomicU32::new(m.w64),
        host64: AtomicBool::new(false),
    });
    AddressSpace::settle(&proc.space);
    proc
}

/// A process for a Linux program (docs/LINUX.md): an object for the
/// scheduler, the process list and the accounts, without threads yet and
/// with nothing of OS/2 in its (bare) address space.
pub fn foreign(space: AddressSpace, name: &str, path: &str) -> Arc<Process> {
    let p = make(Made {
        pid: NEXT_PID.fetch_add(1, Ordering::Relaxed),
        // (Its Linux parent is linux::Proc's.)
        ppid: u32::MAX,
        space,
        exe: Module::foreign(name.into(), path.into()),
        handles: Vec::new(),
        env: 0,
        cmdline: 0,
        info: 0,
        cwd: (2, Default::default()),
        parent: None,
        session: 0,
        detached: true,
        traced: false,
        w32: 0,
        w64: 0,
    });
    p.background.store(true, Ordering::Relaxed);
    PROCESSES.lock().push(p.clone());
    p
}

impl Process {
    /// List a Linux process's new thread (not yet started). One created
    /// while the process is ending ends too.
    pub fn add_foreign_thread(self: &Arc<Self>, frame: TrapFrame) -> Arc<Thread> {
        let mut ts = self.threads.lock();
        let t = Thread::new_user(self, self.next_tid.fetch_add(1, Ordering::Relaxed), frame);
        if self.exit.lock().is_some() {
            t.request_exit();
        }
        // (Ended ones are nobody's to collect.)
        ts.retain(|t| t.state() != super::thread::State::Dead);
        ts.push(t.clone());
        t
    }

    /// execve: the process runs another program.
    pub fn set_foreign_exe(&self, name: &str, path: &str) {
        let old = core::mem::replace(&mut *self.module.lock(), Module::foreign(name.into(), path.into()));
        drop(old);
    }
}

pub fn exec(p: ExecParams<'_>) -> Result<Arc<Process>, u32> {
    // Until the process is listed (its modules count as in use from then).
    let _loading = loader::lock();
    let data = crate::fs::read_module_file(p.path).map_err(|e| match e {
        loader::err::NOT_ENOUGH_MEMORY => e,
        _ => loader::err::FILE_NOT_FOUND,
    })?;
    let mut space = AddressSpace::new().ok_or(loader::err::NOT_ENOUGH_MEMORY)?;
    let exe = loader::load_exe_with(&p.env, p.path, data, &mut space)?;
    let start = exe.start.ok_or(loader::err::INVALID_MODULETYPE)?;

    // Environment (its own tile so 16-bit code gets a selector for it).
    let (block, cmd_off) = env_block(&p.env, p.path, p.program, p.args);
    let env = space
        .alloc(block.len() as u32, pag::READ | pag::WRITE | pag::COMMIT, SegKind::Data, None)
        .map_err(|e| e.code())?;
    space.poke_bytes(env, &block);
    // The segment is exactly as long as the block, as on OS/2: CMD.EXE
    // sizes the environment with DosSizeSeg and keeps the command line at
    // the end of the segment when it adds variables.
    space.set_seg_limit(env, block.len() as u32 - 1);

    // Information area: PIB, TIBs, local infoseg.
    let info = space
        // (The scheduler writes to it at every switch.)
        .alloc_instance(info_base(), info::SIZE, pag::READ | pag::WRITE | pag::COMMIT | pag::FIXED, SegKind::Data)
        .map_err(|e| e.code())?;
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let ppid = p.parent.as_ref().map_or(0, |q| q.pid);
    let pib = [pid, ppid, exe.hmte as u32, env + cmd_off, env, 0, exe_type(&exe, p.session)];
    write_u32s(&mut space, info + info::PIB, &pib);

    let is64 = exe.format.is64();
    let is_w64 = exe.format == loader::Format::Pe64;
    // A Win32 program: its PEB, and its stack's sizes from its header.
    let is_w32 = exe.format == loader::Format::Pe;
    let mut w32 = 0;
    let mut w32_stack = (0x10_0000, 0x1000);
    if is_w32 {
        w32 = space.alloc(W32_AREA, pag::READ | pag::WRITE, SegKind::Data, None).map_err(|e| e.code())?;
        space.set_mem(w32, vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE).map_err(|e| e.code())?;
        let base = exe.objects.first().map_or(0, |o| o.base);
        let cpus = crate::smp::online_count();
        write_u32s(&mut space, w32 + peb::IMAGE_BASE, &[base]);
        write_u32s(&mut space, w32 + peb::NUMBER_OF_PROCESSORS, &[cpus]);
        // Windows XP (5.1, build 2600 and, in the high word, Service
        // Pack 3, VER_PLATFORM_WIN32_NT).
        write_u32s(&mut space, w32 + peb::OS_MAJOR, &[5, 1, 0x300 << 16 | 2600, 2]);
        // BeingDebugged (a byte at 2): a program started under a debugger.
        write_u32s(&mut space, w32, &[(p.traced as u32) << 16]);
        if let Some((reserve, commit)) = exe.image.as_deref().and_then(loader::peload::stack_sizes) {
            w32_stack = (reserve, commit);
        }
    }
    let mut w64 = 0;
    if is_w64 {
        w64 = space.alloc(W64_AREA, pag::READ | pag::WRITE, SegKind::Data, None).map_err(|e| e.code())?;
        space.set_mem(w64, vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE).map_err(|e| e.code())?;
        let base = exe.objects.first().map_or(0, |o| o.base);
        write_u64s(&mut space, w64 + peb64::IMAGE_BASE, &[base as u64]);
        write_u32s(&mut space, w64 + peb64::NUMBER_OF_PROCESSORS, &[crate::smp::online_count()]);
        // Windows 7, build 7601, Service Pack 1.
        write_u32s(&mut space, w64 + peb64::OS_MAJOR, &[6, 1, 0x100 << 16 | 7601, 2]);
        space.poke_bytes(w64 + peb64::BEING_DEBUGGED, &[p.traced as u8]);
        if let Some((reserve, commit)) = exe.image.as_deref().and_then(loader::peload::stack_sizes) {
            w32_stack = (reserve, commit);
        }
    }
    if is64 {
        // PIB: pid, ppid, hmte, (pad), command line, environment,
        // status, type.
        let i64 = space
            .alloc_instance(info64_base(), INFO64_SIZE, pag::READ | pag::WRITE | pag::COMMIT, SegKind::Data)
            .map_err(|e| e.code())?;
        write_u32s(&mut space, i64, &[pid, ppid, exe.hmte as u32, 0]);
        write_u64s(&mut space, i64 + 16, &[(env + cmd_off) as u64, env as u64]);
        write_u32s(&mut space, i64 + 32, &[0, exe_type(&exe, p.session)]);
    }

    // Stack.
    let (stack_flat, stack_sel, stack_off) = if is64 && !is_w64 {
        // 64-bit programs: 4 MB (STACK64), growing down from a committed top page
        // over a guard page.
        let size = STACK64;
        let base = space.alloc(size, pag::READ | pag::WRITE, SegKind::Data, None).map_err(|e| e.code())?;
        let _ = space.set_mem(base + size - vm::PAGE, vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE);
        let _ = space.set_mem(base + size - 2 * vm::PAGE, vm::PAGE, pag::COMMIT | pag::GUARD | pag::READ | pag::WRITE);
        (base + size, 0, 0)
    } else if is_w32 || is_w64 {
        // Reserved as the program asks, the committed part at the top,
        // then a guard page: the stack grows down through it.
        let reserve = w32_stack.0.clamp(0x1_0000, 0x1000_0000).next_multiple_of(vm::TILE);
        let commit = w32_stack.1.clamp(vm::PAGE, reserve - 2 * vm::PAGE).next_multiple_of(vm::PAGE);
        let base = space.alloc(reserve, pag::READ | pag::WRITE, SegKind::Data, None).map_err(|e| e.code())?;
        let top = base + reserve;
        let _ = space.set_mem(top - commit, commit, pag::COMMIT | pag::READ | pag::WRITE);
        let _ = space.set_mem(top - commit - vm::PAGE, vm::PAGE, pag::COMMIT | pag::GUARD | pag::READ | pag::WRITE);
        w32_stack = (base, top - commit);
        (top, 0, 0)
    } else if start.stack.flat != 0 || start.stack.sel != 0 {
        (start.stack.flat, start.stack.sel, start.stack.off)
    } else {
        // No stack object: allocate one (32-bit programs).
        let size = 0x10000;
        let base = space
            .alloc(size, pag::READ | pag::WRITE | pag::COMMIT, SegKind::Data, None)
            .map_err(|e| e.code())?;
        (base + size, vm::tile_selector(base + size - 1), 0)
    };

    let mut frame = TrapFrame { rflags: 0x202, ..Default::default() };
    let hmte = exe.hmte as u32;
    if start.entry.is16 {
        let env_sel = vm::tile_selector(env);
        frame.cs = start.entry.sel as u64;
        frame.rip = start.entry.off as u64;
        frame.ss = stack_sel as u64;
        frame.rsp = stack_off as u64;
        frame.ds = start.autodata.map_or(0, |a| exe.objects[a].selector()) as u64;
        frame.es = 0;
        frame.rax = env_sel as u64;
        frame.rbx = cmd_off as u64;
        frame.rcx = (start.autodata_size & 0xffff) as u64;
        if let Some((heap, stack)) = start.windows {
            // Windows' start registers (InitTask takes them): BX the stack
            // size, CX the local heap size, DI the instance (DGROUP), SI
            // the previous instance (none: each Windows task is its own
            // process), ES the PSP (made by InitTask).
            frame.rbx = stack as u64;
            frame.rcx = heap as u64;
            frame.rdi = frame.ds;
            frame.rsi = 0;
            frame.rax = 0;
        }
    } else if is_w64 {
        // The 64-bit W32NTDLL's Rs2W64Start(entry, image base, PEB) in
        // RCX, RDX, R8 (docs/WIN64.md), called from the exit stub: above
        // the return address is the callee's room for four arguments.
        let ntdll = exe.imports.iter().find(|m| m.name == loader::peload::NTDLL).cloned();
        let Some(st) = ntdll.and_then(|m| m.resolve_name("Rs2W64Start", 0).ok()) else {
            crate::trace!("exec: {}: the 64-bit W32NTDLL has no Rs2W64Start", p.path);
            return Err(loader::err::PROC_NOT_FOUND);
        };
        let sp = ((stack_flat - 64) & !15) - 8;
        write_u64s(&mut space, sp, &[loader::gate::slot_address(0, 0) as u64]);
        frame.cs = crate::arch::gdt::USER_CS64 as u64;
        frame.rip = st.flat as u64;
        frame.ss = USER_DS as u64;
        frame.ds = USER_DS as u64;
        frame.es = USER_DS as u64;
        frame.fs = TIB_SEL as u64;
        frame.rsp = sp as u64;
        frame.rcx = start.entry.flat as u64;
        frame.rdx = exe.objects.first().map_or(0, |o| o.base) as u64;
        frame.r8 = w64 as u64;
    } else if is64 {
        // _start(hmod, 0, env, cmdline) in RDI, RSI, RDX, RCX, called
        // from the exit stub: RSP + 8 is 16-byte aligned (System V).
        let sp = ((stack_flat - 64) & !15) - 8;
        let exit_stub = loader::gate::slot_address(0, 0);
        write_u64s(&mut space, sp, &[exit_stub as u64]);
        frame.cs = crate::arch::gdt::USER_CS64 as u64;
        frame.rip = start.entry.flat as u64;
        frame.ss = USER_DS as u64;
        frame.ds = USER_DS as u64;
        frame.es = USER_DS as u64;
        frame.fs = TIB_SEL as u64;
        frame.rsp = sp as u64;
        frame.rdi = hmte as u64;
        frame.rdx = env as u64;
        frame.rcx = (env + cmd_off) as u64;
    } else if is_w32 {
        // W32NTDLL's Rs2W32Start(entry, image base, PEB): it runs the
        // DLLs' entry points, then the program's (docs/WIN32.md).
        let ntdll = exe.imports.iter().find(|m| m.name == loader::peload::NTDLL).cloned();
        let Some(st) = ntdll.and_then(|m| m.resolve_name("Rs2W32Start", 0).ok()) else {
            crate::trace!("exec: {}: W32NTDLL has no Rs2W32Start", p.path);
            return Err(loader::err::PROC_NOT_FOUND);
        };
        let sp = (stack_flat - 16) & !15;
        let exit_stub = loader::gate::slot_address(0, 0);
        let base = exe.objects.first().map_or(0, |o| o.base);
        write_u32s(&mut space, sp - 4, &[exit_stub, start.entry.flat, base, w32]);
        frame.cs = USER_CS as u64;
        frame.rip = st.flat as u64;
        frame.ss = USER_DS as u64;
        frame.ds = USER_DS as u64;
        frame.es = USER_DS as u64;
        frame.fs = TIB_SEL as u64;
        frame.rsp = (sp - 4) as u64;
    } else {
        // [esp] = return address (exit stub), hmod, 0, env, cmdline.
        let sp = (stack_flat - 20) & !3;
        let exit_stub = loader::gate::slot_address(0, 0);
        write_u32s(&mut space, sp, &[exit_stub, hmte, 0, env, env + cmd_off]);
        frame.cs = USER_CS as u64;
        frame.rip = start.entry.flat as u64;
        frame.ss = USER_DS as u64;
        frame.ds = USER_DS as u64;
        frame.es = USER_DS as u64;
        frame.fs = TIB_SEL as u64;
        frame.rsp = sp as u64;
    }

    let mut handles = p.handles;
    if handles.is_empty() {
        handles = alloc::vec![Some(Handle::Con), Some(Handle::Con), Some(Handle::Con)];
    }
    let cwd = match &p.parent {
        Some(q) => q.cwd.lock().clone(),
        None => (2, Default::default()),
    };
    let proc = make(Made {
        pid,
        ppid,
        space,
        exe: exe.clone(),
        handles,
        env,
        cmdline: env + cmd_off,
        info,
        cwd,
        parent: p.parent.clone(),
        session: p.session,
        detached: p.detached,
        traced: p.traced,
        w32,
        w64,
    });
    let stack_bottom = if is64 && !is_w64 { stack_flat - STACK64 } else if is_w32 || is_w64 { w32_stack.1 } else { stack_flat.saturating_sub(start.stack.flat.min(0x10000).max(0x1000)) };
    let t = proc.new_thread(frame, stack_bottom, stack_flat)?;
    if is_w64 {
        write_u64s(&mut proc.space.lock(), teb64(w64, t.tid) + teb64::DEALLOCATION_STACK, &[w32_stack.0 as u64]);
    }
    {
        let mut sp = proc.space.lock();
        write_linfoseg(&proc, &mut sp, &start, &exe, &t, env, cmd_off);
    }
    // DLL initialisation runs on thread 1 before the entry point.
    let calls = crate::api::module::init_order(core::slice::from_ref(&exe), &proc);
    crate::api::module::start(&proc, &t, t.user_frame(), calls, true, None);
    PROCESSES.lock().push(proc.clone());
    crate::session::claim_leader(p.session, pid);
    if p.traced {
        crate::api::debug::traced(&proc);
    }
    sched::start(t);
    Ok(proc)
}

fn exe_type(exe: &Module, session: u32) -> u32 {
    // PIB type: 0 full screen, 2 VIO window, 3 PM, 4 detached. A text
    // program's type is its session's.
    match exe.app_type {
        3 => 3,
        _ if crate::session::is_windowable(session) => 2,
        _ => 0,
    }
}

fn write_u32s(space: &mut AddressSpace, at: u32, v: &[u32]) {
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    space.poke_bytes(at, &b);
}

fn write_linfoseg(
    p: &Process,
    space: &mut AddressSpace,
    start: &loader::Start,
    exe: &Module,
    t: &Thread,
    env: u32,
    cmd_off: u32,
) {
    // LINFOSEG: pidCurrent, pidParent, prtyCurrent, tidCurrent, sgCurrent,
    // rfProcStatus, dummy1, fForeground, typeProcess, dummy2,
    // selEnvironment, offCmdLine, cbDataSegment, cbStack, cbHeap, hmod,
    // selDS.
    let mut b = Vec::new();
    let sg = p.session.load(Ordering::Relaxed);
    let fg = (sg == crate::session::foreground()) as u8;
    for w in [p.pid as u16, p.ppid as u16, 0x200, t.tid as u16, sg as u16] {
        b.extend_from_slice(&w.to_le_bytes());
    }
    // rfProcStatus, dummy1, fForeground (USHORT), typeProcess, dummy2.
    b.extend_from_slice(&[0, 0, fg, 0, exe_type(exe, sg) as u8, 0]);
    // Align: selEnvironment at offset 16.
    while b.len() < 16 {
        b.push(0);
    }
    let words = [
        vm::tile_selector(env),
        cmd_off as u16,
        start.autodata_size as u16,
        0,
        0,
        exe.hmte,
        start.autodata.map_or(0, |a| exe.objects[a].selector()),
    ];
    for w in words {
        b.extend_from_slice(&w.to_le_bytes());
    }
    space.poke_bytes(p.info + info::LINFOSEG, &b);
}

impl Process {
    /// Some thread of the process is still alive (to take a signal).
    pub fn has_live_thread(&self) -> bool {
        self.threads.lock().iter().any(|t| t.state() != super::thread::State::Dead)
    }

    /// Create a thread (not yet started).
    pub fn new_thread(self: &Arc<Self>, frame: TrapFrame, stack_bottom: u32, stack_top: u32) -> Result<Arc<Thread>, u32> {
        // Thread IDs are reused as on OS/2: the lowest one not in the list
        // (ended threads stay there until DosWaitThread collects them); when
        // all are taken, ended threads nobody collected give theirs up.
        // The ID is chosen and the thread listed in one critical section
        // (two threads of the process may create threads at once). A
        // thread created while the process is ending ends too.
        let t = {
            let mut ts = self.threads.lock();
            let free = |ts: &Vec<Arc<Thread>>| (1..=info::MAX_THREADS).find(|&n| !ts.iter().any(|t| t.tid == n));
            let tid = match free(&ts) {
                Some(n) => n,
                None => {
                    ts.retain(|t| t.state() != super::thread::State::Dead);
                    free(&ts).ok_or(164u32)? // ERROR_MAX_THRDS_REACHED
                }
            };
            let t = Thread::new_user(self, tid, frame);
            // A Win32 thread's FS is its TEB, which is its OS/2 TIB too.
            let w32 = self.w32.load(Ordering::Relaxed);
            t.set_tib(if w32 != 0 { w32 + tid * vm::PAGE } else { self.info + info::TIB0 + tid * info::TIB_STRIDE });
            t.stack_base.store(stack_bottom, Ordering::Relaxed);
            t.stack_top.store(stack_top, Ordering::Relaxed);
            if self.exit.lock().is_some() && self.exitlist_tid.load(Ordering::Relaxed) == 0 {
                t.request_exit();
            }
            ts.push(t.clone());
            t
        };
        let tid = t.tid;
        self.next_tid.store(tid + 1, Ordering::Relaxed);
        let tib = t.tib();
        let tib2 = self.info + info::TIB0 + tid * info::TIB_STRIDE + info::TIB2;
        let w32 = self.w32.load(Ordering::Relaxed);
        {
            let mut sp = self.space.lock();
            if w32 != 0 {
                // The TEB: Windows' stack fields (base is the top, limit
                // the lowest committed page), OS/2's TIB2, version and
                // ordinal where Windows has fields programs do not use.
                let _ = sp.set_mem(tib, vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE);
                sp.poke_bytes(tib, &[0u8; vm::PAGE as usize]);
                write_u32s(&mut sp, tib, &[0xffff_ffff, stack_top, stack_bottom, tib2, 20, t.id, tib]);
                write_u32s(&mut sp, tib + teb::CLIENT_PID, &[self.pid, tid]);
                write_u32s(&mut sp, tib + teb::PEB, &[w32]);
            } else {
                // TIB: exception chain (-1 = end), stack base, stack
                // limit, TIB2, version, ordinal.
                write_u32s(&mut sp, tib, &[0xffff_ffff, stack_bottom, stack_top, tib2, 20, t.id]);
            }
            write_u32s(&mut sp, tib2, &[tid, t.priority(), 20, 0]);
            if self.is64() || self.host64.load(Ordering::Acquire) {
                write_tib64(&mut sp, tid, stack_bottom, stack_top, tib2, t.id);
            }
        }
        let w64 = self.w64.load(Ordering::Relaxed);
        if w64 != 0 {
            self.new_teb64(&t, w64, stack_bottom, stack_top)?;
        }
        Ok(t)
    }

    /// Make the 64-bit TEB of a new thread; its GS is the selector whose
    /// base every thread switch sets (gdt::TEB_SEL).
    fn new_teb64(&self, t: &Thread, w64: u32, stack_bottom: u32, stack_top: u32) -> Result<(), u32> {
        let teb = teb64(w64, t.tid);
        let mut sp = self.space.lock();
        sp.set_mem(teb, 2 * vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE).map_err(|e| e.code())?;
        sp.poke_bytes(teb, &[0u8; vm::PAGE as usize]);
        sp.poke_bytes(teb + vm::PAGE, &[0u8; vm::PAGE as usize]);
        write_u64s(&mut sp, teb + teb64::STACK_BASE, &[stack_top as u64, stack_bottom as u64]);
        write_u64s(&mut sp, teb + teb64::SELF, &[teb as u64]);
        write_u64s(&mut sp, teb + teb64::CLIENT_PID, &[self.pid as u64, t.tid as u64]);
        write_u64s(&mut sp, teb + teb64::PEB, &[w64 as u64]);
        write_u64s(&mut sp, teb + teb64::DEALLOCATION_STACK, &[stack_bottom as u64]);
        t.user_frame().gs = TEB_SEL as u64;
        Ok(())
    }

    /// A thread ends by itself (DosExit EXIT_THREAD, its function
    /// returned): true if other threads go on (`t` is told to end), false
    /// if it is the last one, which ends the process. Decided under the
    /// thread list's lock: two last threads ending at once on two CPUs
    /// must not both leave it to the other.
    pub fn end_thread(&self, t: &Arc<Thread>) -> bool {
        let ts = self.threads.lock();
        let others = ts
            .iter()
            .any(|o| !Arc::ptr_eq(o, t) && o.state() != super::thread::State::Dead && !o.exit_requested());
        if others {
            t.request_exit();
        }
        others
    }

    /// Make this 32-bit program able to host 64-bit DLLs: the 64-bit
    /// process information area (PIB, a TIB per thread), as a 64-bit
    /// program has it.
    pub fn host64(&self) -> Result<(), u32> {
        if self.is64() || self.host64.load(Ordering::Acquire) {
            return Ok(());
        }
        {
            let mut sp = self.space.lock();
            if self.host64.load(Ordering::Acquire) {
                return Ok(());
            }
            let mut ty = [0u8; 4];
            sp.read_bytes(self.info + info::PIB + 24, &mut ty);
            let i64 = sp
                .alloc_instance(info64_base(), INFO64_SIZE, pag::READ | pag::WRITE | pag::COMMIT, SegKind::Data)
                .map_err(|e| e.code())?;
            write_u32s(&mut sp, i64, &[self.pid, self.ppid, self.exe().hmte as u32, 0]);
            write_u64s(&mut sp, i64 + 16, &[self.cmdline as u64, self.env as u64]);
            write_u32s(&mut sp, i64 + 32, &[0, u32::from_le_bytes(ty)]);
            // (Threads made from now on get theirs in create_thread.)
            self.host64.store(true, Ordering::Release);
        }
        let ts: Vec<Arc<Thread>> = self.threads.lock().clone();
        let mut sp = self.space.lock();
        for t in ts.iter().filter(|t| t.state() != super::thread::State::Dead) {
            let tib2 = self.info + info::TIB0 + t.tid * info::TIB_STRIDE + info::TIB2;
            let (lo, hi) = (t.stack_base.load(Ordering::Relaxed), t.stack_top.load(Ordering::Relaxed));
            write_tib64(&mut sp, t.tid, lo, hi, tib2, t.id);
        }
        Ok(())
    }

    /// A 64-bit program (docs/API64.md).
    pub fn is64(&self) -> bool {
        self.exe().format.is64()
    }

    pub fn main_thread(&self) -> Option<Arc<Thread>> {
        self.threads.lock().first().cloned()
    }

    /// The value of environment variable `name` (its name in any case).
    pub fn env_var(&self, name: &str) -> Option<String> {
        let mut sp = self.space.lock();
        let mut a = self.env;
        let mut buf = [0u8; 256];
        for _ in 0..1024 {
            // One string, read a piece at a time.
            let mut s = Vec::new();
            loop {
                if !sp.read_bytes(a + s.len() as u32, &mut buf[..1]) {
                    return None;
                }
                if buf[0] == 0 || s.len() >= 4096 {
                    break;
                }
                s.push(buf[0]);
            }
            if s.is_empty() {
                return None;
            }
            a += s.len() as u32 + 1;
            if let Some(eq) = s.iter().position(|&b| b == b'=') {
                if s[..eq].eq_ignore_ascii_case(name.as_bytes()) {
                    return Some(String::from_utf8_lossy(&s[eq + 1..]).into_owned());
                }
            }
        }
        None
    }

    /// Under a debugger or not; a Win32 process's PEB says so too
    /// (BeingDebugged, which IsDebuggerPresent reads).
    pub fn set_debugged(&self, on: bool) {
        self.debugged.store(on, Ordering::Relaxed);
        let w32 = self.w32.load(Ordering::Relaxed);
        if w32 != 0 {
            let _ = self.space.lock().poke_bytes(w32 + peb::BEING_DEBUGGED, &[on as u8]);
        }
    }

    pub fn is_16bit(&self) -> bool {
        self.exe().is16
    }

    /// Terminate the whole process: records the result and makes every
    /// thread (including the caller) exit at its next return to user mode.
    pub fn exit(self: &Arc<Self>, cause: u32, code: u32) {
        {
            let mut e = self.exit.lock();
            if e.is_some() {
                return;
            }
            *e = Some(ExitInfo { cause, code });
        }
        // With an exit list or DLL termination routines, the current
        // thread runs them first (in user mode) and the other threads end
        // now.
        let me = sched::current_opt();
        let have_list = !self.exitlist.lock().is_empty() || !crate::api::module::term_order(self).is_empty();
        if let (true, Some(me)) = (have_list, me) {
            if me.process().is_some_and(|p| Arc::ptr_eq(&p, self)) {
                for t in self.threads.lock().iter() {
                    if !Arc::ptr_eq(t, &me) {
                        sched::kill(t);
                    }
                }
                self.exitlist_tid.store(me.tid, Ordering::Relaxed);
                self.exitlist_next.store(true, Ordering::Relaxed);
                return;
            }
        }
        // Ended from outside (DosKillProcess, a signal's default action
        // posted by another process): thread 1 (or the first live thread)
        // leaves whatever it waits for and runs the exit list.
        if have_list {
            let runner = {
                let ts = self.threads.lock();
                let live = |t: &&Arc<Thread>| t.state() != super::thread::State::Dead && !t.exit_requested();
                ts.iter().find(|t| t.tid == 1 && live(t)).or_else(|| ts.iter().find(live)).cloned()
            };
            if let Some(r) = runner {
                for t in self.threads.lock().iter() {
                    if !Arc::ptr_eq(t, &r) {
                        sched::kill(t);
                    }
                }
                self.exitlist_tid.store(r.tid, Ordering::Relaxed);
                self.exitlist_next.store(true, Ordering::Relaxed);
                r.interrupt();
                sched::wake(&r);
                return;
            }
        }
        self.finish_exit(ExitInfo { cause, code });
    }

    /// Make every thread end.
    pub fn finish_exit(self: &Arc<Self>, _info: ExitInfo) {
        for t in self.threads.lock().iter() {
            sched::kill(t);
        }
    }

    /// Called by `exit_current` as each thread dies; the last one finishes
    /// the process.
    pub fn thread_exited(self: &Arc<Self>) {
        {
            // A dying owner releases the critical section.
            let me = sched::current().tid;
            let mut cs = self.critsec.lock();
            if cs.0 == me {
                *cs = (0, 0);
            }
            drop(cs);
            // Mutexes it owned: waiters get ERROR_SEM_OWNER_DIED now.
            crate::api::sem::thread_ended(self.pid, me);
            crate::api::xproc::thread_ended(self, me);
            crate::api::module::thread_ended(sched::current().id);
            crate::api::thunk::thread_ended(sched::current().id);
            // The stack DosCreateThread allocated (the thread is in the
            // kernel now and never touches it again).
            let stack = sched::current().owned_stack.swap(0, Ordering::Relaxed);
            if stack != 0 {
                let _ = self.space.lock().free(stack);
            }
        }
        self.thread_waiters.wake_all();
        // Whether this was the last thread is decided under one lock: the
        // last two may die on two CPUs at once, and only one may finish.
        let last = {
            let mut ts = self.threads.lock();
            let alive = ts.iter().any(|t| t.state() != super::thread::State::Dead);
            let last = !alive && !ts.is_empty();
            if last {
                ts.clear();
            }
            last
        };
        if !last {
            crate::api::debug::thread_ended(self, sched::current().tid);
            return;
        }
        {
            let mut e = self.exit.lock();
            if e.is_none() {
                *e = Some(ExitInfo { cause: 0, code: 0 });
            }
        }
        // The rest can wait for things (a file closing, the disk), which a
        // thread already dead must not: it would come back to life.
        let p = self.clone();
        crate::task::kthread::spawn("procexit", move || p.finish());
    }

    /// The last thread is gone: everything else the process had.
    fn finish(self: &Arc<Self>) {
        crate::linux::process_ended(self);
        // First: a driver's device must stop before its memory is freed.
        crate::drvproc::process_ended(self);
        crate::fs::redirproc::process_ended(self);
        crate::prof::process_ended(self);
        crate::api::sem::process_ended(self.pid);
        crate::api::timer::process_ended(self.pid);
        crate::api::queue::process_ended(self.pid);
        crate::api::xproc::process_ended(self.pid);
        crate::api::sysctl::process_ended(self.pid);
        crate::api::perf::process_ended(self.pid);
        crate::api::avio::process_ended(self.pid);
        crate::net::socket::process_ended(self.pid);
        crate::audio::process_ended(self.pid);
        crate::api::gpu3d::process_ended(self.pid);
        crate::api::debug::process_ended(self);
        // The program's module (and the file image it keeps).
        loader::unregister_exe(&self.exe());
        crate::session::process_ended(self.pid, self.exit_info().map_or(0, |e| e.code));
        // Its byte-range file locks go, then its handles (pipes see
        // their writers disappear).
        crate::api::filelock::process_ended(self.pid);
        let hs = core::mem::take(&mut *self.handles.lock());
        drop(hs);
        // Its memory and the DLLs it loaded go now, not when its result is
        // collected: that may be much later or never.
        self.release_memory();
        let loaded = core::mem::take(&mut *self.loaded.lock());
        drop(loaded);
        let stand_in = Arc::new(self.exe().stand_in());
        let exe = core::mem::replace(&mut *self.module.lock(), stand_in);
        drop(exe);
        self.finished.store(true, Ordering::SeqCst);
        self.exit_waiters.wake_all();
        let parent = by_pid(self.ppid);
        match &parent {
            Some(pp) => pp.child_waiters.wake_all(),
            None => {}
        }
        // (After the waiters: this waits for a module being loaded.)
        loader::discard_unused();
        // Kept for DosWaitChild only while the parent is alive to collect it.
        let keep = parent.as_ref().is_some_and(|pp| pp.exit_info().is_none()) && !self.detached.load(Ordering::Relaxed) && !self.abandoned.load(Ordering::SeqCst);
        if let Some(pp) = parent.as_ref().filter(|_| keep) {
            crate::api::signal::child_ended(pp);
        }
        // Our own children that ended and were never collected go now.
        for q in all() {
            if q.ppid == self.pid && q.finished.load(Ordering::Acquire) {
                reap(q.pid);
            }
        }
        if self.ppid == 0 && !crate::viowin::started_host(self.pid) {
            let code = self.exit_info().map_or(0, |e| e.code);
            crate::println!("[process {} ({}) ended, code {}]", self.pid, self.exe().name, code);
        }
        if !keep {
            reap(self.pid);
        }
        if self.ppid == 0 {
            crate::boot::process_ended(self.pid);
        }
    }

    /// The program this process runs.
    pub fn exe(&self) -> Arc<Module> {
        self.module.lock().clone()
    }

    /// Free every memory object of an ended process. The address space
    /// itself (now empty) stays as long as the process object.
    fn release_memory(&self) {
        crate::vmfile::sync_all(self);
        // One object per turn of the lock: there may be hundreds of MB.
        loop {
            let mut sp = self.space.lock();
            if let Some(b) = sp.regions.keys().next().copied() {
                let _ = sp.free(b);
            } else if let Some(b) = sp.high64.keys().next().copied() {
                let file = sp.file64(b);
                let _ = sp.release64(b);
                // (Closing it may sleep.)
                drop(sp);
                drop(file);
            } else {
                break;
            }
        }
    }

    pub fn exit_info(&self) -> Option<ExitInfo> {
        *self.exit.lock()
    }
}

/// Remove a terminated process from the table (its memory is released once
/// nothing references it any more).
/// Processes whose reference an interrupt handler held (a 16-bit timer
/// clearing a RAM semaphore): if that was the last one, the process is
/// freed here later, in thread context, not in the handler.
static DEFERRED: SpinLock<Vec<Arc<Process>>> = SpinLock::new(Vec::new());

/// Let go of `p` from interrupt context.
pub fn drop_later(p: Arc<Process>) {
    DEFERRED.lock().push(p);
}

pub fn reap(pid: u32) -> bool {
    let later = core::mem::take(&mut *DEFERRED.lock());
    drop(later);
    // The last reference may go with it: drop it after the table lock
    // (freeing an address space takes other locks and may wait).
    let gone: Vec<Arc<Process>> = {
        let mut ps = PROCESSES.lock();
        let (gone, keep) = core::mem::take(&mut *ps).into_iter().partition(|p| p.pid == pid);
        *ps = keep;
        gone
    };
    let found = !gone.is_empty();
    drop(gone);
    found
}
