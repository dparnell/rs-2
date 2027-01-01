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
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

mod ldr;
mod curdir;
mod ntfile;
mod ntobj;
mod ntreg;
mod ntsec;
pub mod pe;
mod rtl;
mod security;
#[cfg(target_arch = "x86")]
mod thunks;
#[cfg(target_arch = "x86_64")]
mod x64;
#[cfg(target_arch = "x86")]
mod x86;

#[cfg(target_arch = "x86_64")]
pub(crate) use x64::*;
#[cfg(target_arch = "x86")]
pub(crate) use x86::*;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    os2::heap::HOOK.store(busy as fn(i32) as usize, Ordering::Relaxed);
    1
}

unsafe extern "C" {
    #[link_name = "RS2API.433"]
    fn Rs2W32Modules(buf: *mut u32, max: u32) -> u32;
    #[link_name = "RS2API.435"]
    fn Rs2W32DebugRaise(rec: *const ExceptionRecord) -> u32;
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
    #[link_name = "DOSCALLS.318"]
    fn DosLoadModule(fail: *mut u8, n: u32, name: *const u8, h: *mut u32) -> u32;
    #[link_name = "DOSCALLS.321"]
    fn DosQueryProcAddr(h: u32, ord: u32, name: *const u8, p: *mut usize) -> u32;
}

// ---- Exception flags ----

pub const EXCEPTION_NONCONTINUABLE: u32 = 0x01;
pub const EXCEPTION_UNWINDING: u32 = 0x02;
pub const EXCEPTION_EXIT_UNWIND: u32 = 0x04;
pub const STATUS_UNWIND: u32 = 0xC000_0027;

// ---- The TEB ----

/// As W32KERN's: the locks the thread is in, which it is not suspended in.
fn busy(n: i32) {
    const TEB_BUSY: usize = 0x1e4;
    unsafe { set_teb_u32(TEB_BUSY, teb_u32(TEB_BUSY).wrapping_add(n as u32)) };
}

unsafe fn teb_u32(off: usize) -> u32 {
    unsafe { (teb().add(off) as *const u32).read_volatile() }
}

/// A pointer in the TEB.
unsafe fn teb_ptr(off: usize) -> usize {
    unsafe { (teb().add(off) as *const usize).read_volatile() }
}

unsafe fn set_teb_ptr(off: usize, v: usize) {
    unsafe { (teb().add(off) as *mut usize).write_volatile(v) }
}

unsafe fn set_teb_u32(off: usize, v: u32) {
    unsafe { (teb().add(off) as *mut u32).write_volatile(v) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtCurrentTeb() -> *mut u8 {
    teb()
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
    /// Its DLL_PROCESS_ATTACH is some [`attach_new`]'s to do.
    claimed: bool,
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
        let mut m = Mod { base, hmte, claimed: base == exe, attached: base == exe, tls: None };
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

/// The TEBs of the process's Win32 threads. (A TEB stays mapped when its
/// thread has ended: the next thread with its ID gets it, zeroed.)
static mut TEBS: Vec<usize> = Vec::new();

#[allow(static_mut_refs)]
fn tebs() -> &'static mut Vec<usize> {
    unsafe { &mut TEBS }
}

/// The TLS blocks of the running thread and of all the others: one per
/// module with a TLS directory, a copy of its template (TEB+0x2C, or 0x58,
/// points to the array). The others too, as in Windows: a DLL loaded
/// later is called on threads that were there before it.
fn tls_alloc_threads() {
    let _g = MODS.lock();
    let me = teb() as usize;
    if !tebs().contains(&me) {
        tebs().push(me);
    }
    let templates = tls_templates();
    if templates.is_empty() {
        return;
    }
    for &t in tebs().iter() {
        let at = (t + teb::TLS_POINTER) as *mut usize;
        let old = unsafe { at.read_volatile() } as *mut usize;
        // The array's length is kept in the word before it.
        let have = if old.is_null() { 0 } else { unsafe { old.sub(1).read() } };
        if have >= templates.len() {
            continue;
        }
        let mut arr: Vec<usize> = Vec::with_capacity(templates.len() + 1);
        arr.push(templates.len());
        for (i, t) in templates.iter().enumerate() {
            if i < have {
                arr.push(unsafe { old.add(i).read() });
                continue;
            }
            let size = t.end - t.start + t.zero_fill as usize;
            // (Aligned for whatever is in it.)
            let mut b: Vec<u128> = alloc::vec![0u128; size.max(4).div_ceil(16)];
            unsafe { core::ptr::copy_nonoverlapping(t.start as *const u8, b.as_mut_ptr() as *mut u8, t.end - t.start) };
            arr.push(b.as_mut_ptr() as usize);
            core::mem::forget(b);
        }
        let p = arr.as_mut_ptr();
        core::mem::forget(arr);
        // (The old array stays: its thread may be reading it.)
        unsafe { at.write_volatile(p.add(1) as usize) };
    }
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
        let f = unsafe { (at as *const usize).read() };
        if f == 0 {
            break;
        }
        call(f, m.base as usize, reason as usize, 0, 0);
        at += size_of::<usize>();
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
    call(entry as usize, m.base as usize, reason as usize, reserved as usize, 0) as i32 != 0 || reason != DLL_PROCESS_ATTACH
}

fn attach_new(reserved: u32) -> bool {
    // Every module not attached yet: also those another call brought into
    // the list (LoadLibrary asks Rs2W32BaseOfHmte first, which refreshes
    // it), not only the ones this refresh finds.
    refresh();
    let new: Vec<Mod> = {
        let _g = MODS.lock();
        // A DllMain that loads a DLL starts that one only, and what came
        // with it: those that wait for their turn may need the one that is
        // starting now (MSYS2's DLLs msys-2.0.dll).
        modules()
            .iter_mut()
            .filter(|m| !m.claimed)
            .map(|m| {
                m.claimed = true;
                *m
            })
            .collect()
    };
    tls_alloc_threads();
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
    tls_alloc_threads();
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
    let _g = MODS.lock();
    let me = teb() as usize;
    tebs().retain(|&t| t != me);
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
pub extern "C" fn Rs2W32ModuleOfAddress(addr: usize) -> u32 {
    let Ok(addr) = u32::try_from(addr) else { return 0 };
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
        for i in (0u32..).step_by(size_of::<usize>()) {
            let t = unsafe { ((base.wrapping_add(if names != 0 { names } else { iat }) + i) as *const usize).read_unaligned() };
            if t == 0 {
                break;
            }
            let by_ordinal = t >> (usize::BITS - 1) != 0;
            let t = t as u32;
            let mut p = 0usize;
            let (ord, s) = if by_ordinal { (t & 0xffff, core::ptr::null()) } else { (0, base.wrapping_add(t + 2) as *const u8) };
            unsafe {
                os2::DosQueryProcAddr(h, ord, s, &mut p);
                ((base.wrapping_add(iat) + i) as *mut usize).write_unaligned(p);
            }
        }
    }
}

/// Start the program at `base` (the exception dispatcher is set).
fn start(entry: usize, base: u32) -> ! {
    EXE_BASE.store(base, Ordering::Relaxed);
    unsafe { added_imports(base) };
    curdir::init(unsafe { teb_ptr(teb::PEB) } as usize);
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
    // Calls queued by the DLLs' entry points (QueueUserAPC; Cygwin's starts
    // its signal thread so).
    ntobj::NtTestAlert();
    let peb = unsafe { teb_ptr(teb::PEB) };
    let code = call(entry, peb, 0, 0, 0);
    Rs2W32ProcessDetach();
    unsafe { os2::DosExit(1, code as u32) };
    loop {}
}

// ---- Exceptions ----

static TOP_FILTER: AtomicUsize = AtomicUsize::new(0);

/// SetUnhandledExceptionFilter: the previous filter.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32SetUnhandledFilter(f: usize) -> usize {
    TOP_FILTER.swap(f, Ordering::AcqRel)
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2W32QueryUnhandledFilter() -> usize {
    TOP_FILTER.load(Ordering::Acquire)
}

const EXCEPTION_EXECUTE_HANDLER: i32 = 1;
const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;

/// No handler took it: the unhandled exception filter, then the kernel.
unsafe fn unhandled(rec: *mut ExceptionRecord, ctx: *mut Context) -> ! {
    unsafe {
        let f = TOP_FILTER.load(Ordering::Acquire);
        if f != 0 {
            let mut ep = ExceptionPointers { record: rec, context: ctx };
            match call(f, &mut ep as *mut ExceptionPointers as usize, 0, 0, 0) as i32 {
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
        os2::DosExit(1, (*rec).code);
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
    list: core::cell::UnsafeCell<Vec<(usize, usize)>>,
    count: AtomicU32,
}

unsafe impl Sync for Vectored {}

impl Vectored {
    const fn new() -> Vectored {
        Vectored { lock: AtomicBool::new(false), list: core::cell::UnsafeCell::new(Vec::new()), count: AtomicU32::new(0) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Vec<(usize, usize)>) -> R) -> R {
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

    fn add(&self, first: u32, f: usize) -> usize {
        static NEXT: AtomicUsize = AtomicUsize::new(0x5645_0000);
        let h = NEXT.fetch_add(4, Ordering::Relaxed);
        self.with(|l| l.insert(if first != 0 { 0 } else { l.len() }, (h, f)));
        h
    }

    fn remove(&self, h: usize) -> u32 {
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
        .any(|&(_, f)| call(f, &mut ep as *mut ExceptionPointers as usize, 0, 0, 0) as i32 == EXCEPTION_CONTINUE_EXECUTION)
}

/// Go on where the context says.
unsafe fn resume(rec: *mut ExceptionRecord, ctx: *mut Context) {
    unsafe {
        vectored(&CONTINUE_HANDLERS, rec, ctx);
        Rs2W32Continue(ctx);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAddVectoredExceptionHandler(first: u32, f: usize) -> usize {
    HANDLERS.add(first, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlRemoveVectoredExceptionHandler(h: usize) -> u32 {
    HANDLERS.remove(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAddVectoredContinueHandler(first: u32, f: usize) -> usize {
    CONTINUE_HANDLERS.add(first, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlRemoveVectoredContinueHandler(h: usize) -> u32 {
    CONTINUE_HANDLERS.remove(h)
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
