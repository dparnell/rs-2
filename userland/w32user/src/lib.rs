//! W32USER.DLL: USER32, GDI32 and COMDLG32 of rs2's Win32 layer
//! (docs/WIN32.md). The kernel's PE loader sends programs' imports of
//! USER32, GDI32, MSIMG32 and COMDLG32 here: one DLL, because windows,
//! DCs and GDI objects share their state.
//!
//! The window manager and GDI are WIN16's (userland/win16) in 32-bit
//! form: every Windows window is a PM window (a frame for a top-level
//! one), messages are translated both ways and coordinates flipped
//! (Windows' y grows down), and DCs are PM presentation spaces in RGB
//! mode. Handles stay small numbers, the same kinds WIN16 gives out:
//! windows 0x4004 and up, GDI objects 0x0100 and up, DCs 0x8002 and up,
//! menus and icons in ranges of their own.
//!
//! - text.rs: the character calls and wsprintf;
//! - pm.rs: the PMWIN and PMGPI calls this is built on;
//! - wnd.rs: classes, windows, messages, painting, DefWindowProc;
//! - user32.rs: USER32's entry points;
//! - gdi.rs, bitmap.rs, region.rs, draw.rs: GDI (DCs, objects, text,
//!   drawing, bitmaps and DIBs, regions); gdi32.rs: GDI32's entry points;
//! - ctl.rs (BUTTON, STATIC), edit.rs (EDIT), listbox.rs (LISTBOX,
//!   COMBOBOX), scroll.rs (SCROLLBAR and window scroll bars): the
//!   built-in controls; dialog.rs: dialogs and the dialog manager;
//! - comdlg.rs: COMDLG32's common dialogs;
//! - caret.rs, icon.rs, menu.rs: the caret, icons and cursors, menus;
//! - res.rs: resources (through W32KERN's FindResource).
//!
//! Text is kept in the process's code page (ANSI); the W calls and
//! windows of classes registered with RegisterClassW convert.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]
#![allow(clippy::too_many_arguments)]
#![allow(dead_code)]

extern crate alloc;
extern crate os2;

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

mod bitmap;
mod caret;
mod clip;
mod comdlg;
mod cptab;
mod ctl;
mod ctl3d;
mod dde;
mod progman;
mod ddeml;
mod dialog;
mod dirlist;
mod draw;
mod dwm;
mod edit;
mod emf;
mod foreign;
mod gdi;
mod msctf;
mod gdi2;
mod gdi32;
mod glyph;
mod uniscribe;
mod hook;
mod icon;
mod kern;
mod layout;
mod listbox;
mod mdi;
mod path;
mod menu;
mod opengl;
mod pm;
mod print;
mod private;
mod region;
mod res;
mod scroll;
mod spool;
mod spool2;
mod text;
#[cfg(target_arch = "x86")]
mod thunks;
mod user2;
mod user32;
mod winhelp;
mod wmf;
mod wnd;

pub use pm::trace;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));
#[cfg(target_arch = "x86_64")]
#[path = "../../../userland-win64/w64build/src/callback.rs"]
mod callback;
#[cfg(target_arch = "x86_64")]
mod x64;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}


/// State of the DLL (its data is per process). Window procedures may
/// call back in: callers keep borrows short.
pub struct Global<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Global<T> {}
impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global(UnsafeCell::new(v))
    }
    #[allow(clippy::mut_from_ref)]
    pub fn get(&self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

/// A spin lock for the few tables threads change at the same time.
pub struct Lock(AtomicBool);
impl Lock {
    pub const fn new() -> Lock {
        Lock(AtomicBool::new(false))
    }
    pub fn with<R>(&self, f: impl FnOnce() -> R) -> R {
        while self.0.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        let r = f();
        self.0.store(false, Ordering::Release);
        r
    }
}

// ---- Threads and their PM message queues ----

/// A thread's PM anchor block and message queue, made on its first
/// window or message call (as Windows makes a thread's queue).
#[derive(Clone, Copy)]
pub struct Queue {
    pub tid: u32,
    pub hab: u32,
    pub hmq: u32,
}

static QUEUES: Global<Vec<Queue>> = Global::new(Vec::new());
static QLOCK: Lock = Lock::new();

/// The thread's ID (TIB2's, which a Win32 TEB points at as an OS/2 TIB
/// does); for a Windows 3.x task, whose threads take turns, the first
/// thread's.
pub fn tid() -> u32 {
    if kern::one_queue() {
        return 1;
    }
    let v: u32;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {0}, dword ptr fs:[0x0c]", "mov {0}, dword ptr [{0}]", out(reg) v, options(nostack, readonly));
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {0:e}, dword ptr fs:[0x0c]", "mov {0:e}, dword ptr [{0:r}]", out(reg) v, options(nostack, readonly));
    }
    v
}

/// The process's ID, from the TEB.
pub fn this_pid() -> u32 {
    let p: u32;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {0}, dword ptr fs:[0x20]", out(reg) p, options(nostack, readonly))
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {0:e}, dword ptr gs:[0x40]", out(reg) p, options(nostack, readonly))
    };
    p
}

// ---- Programs of both widths (docs/WIN64.md) ----

/// The size of a pointer, handle, WPARAM or LPARAM in the program's
/// structures.
pub const W: usize = size_of::<usize>();

/// A handle to return, or for a structure: 64 bits, of which 32 count,
/// sign-extended.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if W == 8 { o64 } else { o32 }
}

/// The thread's queue, made if it has none (hmq 0: PM refused, as for a
/// program that is not a PM one).
pub fn queue() -> Queue {
    let t = tid();
    if let Some(q) = QLOCK.with(|| QUEUES.get().iter().find(|q| q.tid == t).copied()) {
        return q;
    }
    let hab = unsafe { pm::WinInitialize(0) };
    let hmq = unsafe { pm::WinCreateMsgQueue(hab, 0) };
    // Windows' menus follow the pointer.
    unsafe { pm::Rs2MenuHover(1) };
    let q = Queue { tid: t, hab, hmq };
    QLOCK.with(|| QUEUES.get().push(q));
    if hmq != 0 {
        wnd::queue_created(hab);
    }
    q
}

/// The thread's anchor block.
pub fn hab() -> u32 {
    queue().hab
}

/// The queue of a thread, if it has one.
pub fn queue_of(t: u32) -> Option<Queue> {
    QLOCK.with(|| QUEUES.get().iter().find(|q| q.tid == t).copied())
}

// ---- Strings ----

/// The bytes of a NUL-terminated string.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// A string argument as bytes; a resource ID or atom (below 0x10000) as
/// None.
pub fn far_str<'a>(p: usize) -> Option<&'a [u8]> {
    if p >> 16 == 0 { None } else { Some(unsafe { cstr(p as *const u8) }) }
}

/// A W string argument in the process code page; None for an ID.
pub fn wide_str(p: usize) -> Option<Vec<u8>> {
    if p >> 16 == 0 { None } else { Some(narrow(unsafe { wstr(p as *const u16) })) }
}

/// UTF-16 to the process code page.
pub fn narrow(w: &[u16]) -> Vec<u8> {
    w.iter().map(|&c| kern::wide_to_byte(c)).collect()
}

/// The process code page to UTF-16.
pub fn to_wide(b: &[u8]) -> Vec<u16> {
    b.iter().map(|&c| kern::byte_to_wide(c)).collect()
}

/// A NUL-terminated copy.
pub fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

pub fn zw(s: &[u16]) -> Vec<u16> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// Copy text to a buffer of `max` characters (NUL-terminated, truncated
/// to fit): the characters copied.
pub fn copy_out(t: &[u8], buf: *mut u8, max: i32) -> usize {
    if buf.is_null() || max <= 0 {
        return 0;
    }
    let n = t.len().min(max as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n
}

pub fn copy_out_w(t: &[u16], buf: *mut u16, max: i32) -> usize {
    if buf.is_null() || max <= 0 {
        return 0;
    }
    let n = t.len().min(max as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n
}

/// The pointer of a flat address (WIN16's 16:16 addresses are flat here).
pub fn flat(p: usize) -> *mut u8 {
    p as *mut u8
}

/// Run `f` with the x87's exceptions masked, the caller's FPU state
/// (control word, status flags) back as it was afterwards. Floating point
/// code here (the font metrics) runs under the program's control word:
/// Delphi unmasks invalid operations, and a NaN converted by `fistp` would
/// leave one pending that the program's next FWAIT reports (Windows' GDI
/// runs in the kernel, with its own FPU state). A 64-bit program's is SSE's.
#[cfg(target_arch = "x86")]
pub fn fpu_quiet<R>(what: &str, f: impl FnOnce() -> R) -> R {
    let mut env = [0u8; 28];
    // FNSTENV stores the environment and masks every exception.
    unsafe { core::arch::asm!("fnstenv [{}]", in(reg) env.as_mut_ptr(), options(nostack)) };
    let r = f();
    let _ = what;
    unsafe { core::arch::asm!("fldenv [{}]", in(reg) env.as_ptr(), options(nostack)) };
    r
}

#[cfg(target_arch = "x86_64")]
pub fn fpu_quiet<R>(_what: &str, f: impl FnOnce() -> R) -> R {
    const MASKED: u32 = 0x1f80;
    let mut was = 0u32;
    unsafe {
        core::arch::asm!("stmxcsr [{}]", in(reg) &mut was, options(nostack));
        core::arch::asm!("ldmxcsr [{}]", in(reg) &MASKED, options(nostack, readonly));
    }
    let r = f();
    unsafe { core::arch::asm!("ldmxcsr [{}]", in(reg) &was, options(nostack, readonly)) };
    r
}

// ---- RECT and POINT ----

/// A RECT (left, top, right, bottom: 32-bit).
pub fn read_rect(p: usize) -> Option<[i32; 4]> {
    if p == 0 {
        return None;
    }
    let q = p as *const i32;
    Some(unsafe { [q.read_unaligned(), q.add(1).read_unaligned(), q.add(2).read_unaligned(), q.add(3).read_unaligned()] })
}

pub fn write_rect(p: usize, r: [i32; 4]) {
    if p == 0 {
        return;
    }
    let q = p as *mut i32;
    for (i, v) in r.iter().enumerate() {
        unsafe { q.add(i).write_unaligned(*v) };
    }
}

pub fn read_point(p: usize) -> Option<(i32, i32)> {
    if p == 0 {
        return None;
    }
    let q = p as *const i32;
    Some(unsafe { (q.read_unaligned(), q.add(1).read_unaligned()) })
}

pub fn write_point(p: usize, v: (i32, i32)) {
    if p == 0 {
        return;
    }
    let q = p as *mut i32;
    unsafe {
        q.write_unaligned(v.0);
        q.add(1).write_unaligned(v.1);
    }
}

pub fn rd32(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

pub fn wr32(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

pub fn rd16(p: usize, o: usize) -> u16 {
    unsafe { ((p + o) as *const u16).read_unaligned() }
}

/// A pointer-sized field.
pub fn rdw(p: usize, o: usize) -> usize {
    unsafe { ((p + o) as *const usize).read_unaligned() }
}

pub fn wrw(p: usize, o: usize, v: usize) {
    unsafe { ((p + o) as *mut usize).write_unaligned(v) }
}

/// `SET W32TRACE=1`: trace windows and messages to the kernel log.
pub fn tracing() -> bool {
    static T: Global<u8> = Global::new(2);
    let t = T.get();
    if *t == 2 {
        let mut v: *const u8 = core::ptr::null();
        *t = (unsafe { os2::DosScanEnv(b"W32TRACE\0".as_ptr(), &mut v) } == 0 && !v.is_null() && unsafe { *v } != b'0') as u8;
    }
    *t == 1
}

/// `SET W32STACK=class`: when a window of that class is created (such as
/// #32770, the dialog a program shows its error in), the code addresses
/// in PE modules on the stack, as module+offset: those above the stack
/// pointer are the calls that led here, those below it are left from
/// calls that have returned (such as the one that failed).
pub fn stack_class() -> Option<&'static [u8]> {
    static T: Global<(u8, [u8; 64], usize)> = Global::new((2, [0; 64], 0));
    let t = T.get();
    if t.0 == 2 {
        let mut v: *const u8 = core::ptr::null();
        t.0 = 0;
        if unsafe { os2::DosScanEnv(b"W32STACK\0".as_ptr(), &mut v) } == 0 && !v.is_null() {
            let mut n = 0;
            while n < 64 && unsafe { *v.add(n) } != 0 {
                t.1[n] = unsafe { *v.add(n) };
                n += 1;
            }
            t.2 = n;
            t.0 = (n > 0) as u8;
        }
    }
    (t.0 == 1).then(|| unsafe { core::slice::from_raw_parts(t.1.as_ptr(), t.2) })
}

unsafe extern "C" {
    #[link_name = "RS2API.433"]
    fn Rs2W32Modules(buf: *mut u32, max: u32) -> u32;
    #[link_name = "DOSCALLS.320"]
    fn DosQueryModuleName(h: u32, n: u32, name: *mut u8) -> u32;
    #[link_name = "DOSCALLS.306"]
    fn DosQueryMem(p: usize, size: *mut u32, flags: *mut u32) -> u32;
}

/// Where the stack is now.
#[inline(always)]
pub fn stack_pointer() -> usize {
    let sp: usize;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {}, esp", out(reg) sp)
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) sp)
    };
    sp
}

/// Write the stack's PE code addresses to the log (see stack_class).
pub fn trace_stack(what: &str) {
    let readable = |p: usize, n: u32| {
        let (mut size, mut flags) = (n, 0u32);
        p > 0x10000 && unsafe { DosQueryMem(p, &mut size, &mut flags) } == 0 && flags & 0x11 == 0x11 && size >= n
    };
    // The modules: (base, end, name).
    let mut m = [0u32; 1024];
    let n = (unsafe { Rs2W32Modules(m.as_mut_ptr(), 512) } as usize).min(512);
    let mut mods: alloc::vec::Vec<(usize, usize, alloc::string::String)> = alloc::vec::Vec::new();
    for i in 0..n {
        let (base, hmte) = (m[i * 2] as usize, m[i * 2 + 1]);
        if !readable(base, 0x40) {
            continue;
        }
        let pe = base + unsafe { ((base + 0x3c) as *const u32).read() } as usize;
        if !readable(pe, 0x54) {
            continue;
        }
        let size = unsafe { ((pe + 0x50) as *const u32).read() } as usize;
        let mut nm = [0u8; 260];
        unsafe { DosQueryModuleName(hmte, 260, nm.as_mut_ptr()) };
        let len = nm.iter().position(|&c| c == 0).unwrap_or(0);
        let file = nm[..len].rsplit(|&c| c == b'\\').next().unwrap_or(&[]);
        mods.push((base, base + size, file.iter().map(|&c| c as char).collect()));
    }
    let esp = stack_pointer();
    let mut out = alloc::format!("{what}:");
    let mut p = (esp & !(W - 1)).saturating_sub(0x4000);
    let mut k = 0;
    while p < esp.saturating_add(0x4000) && k < 400 {
        if p & 0xfff == 0 || p == (esp & !(W - 1)).saturating_sub(0x4000) {
            if !readable(p, 4) {
                p = (p | 0xfff) + 1;
                continue;
            }
        }
        let v = unsafe { (p as *const usize).read() };
        // A return address: after a call instruction (E8 rel32, FF /2).
        if let Some(md) = mods.iter().find(|md| md.0 <= v && v < md.1) {
            let call = readable(v - 6, 6) && unsafe {
                let b = (v - 6) as *const u8;
                b.add(1).read() == 0xe8 || b.read() == 0xff || b.add(1).read() == 0xff || b.add(2).read() == 0xff || b.add(3).read() == 0xff || b.add(4).read() == 0xff
            };
            if call {
                if p == (esp & !(W - 1)) || (p > esp && !out.contains('|')) {
                    out.push_str(" |");
                }
                out.push_str(&alloc::format!(" {}+{:X}", md.2, v - md.0));
                k += 1;
            }
        }
        p += W;
    }
    trace(format_args!("{out}"));
}

/// Call Windows code: a window procedure or callback with four
/// arguments.
pub fn call4(f: usize, a: usize, b: usize, c: usize, d: usize) -> usize {
    #[cfg(target_arch = "x86")]
    unsafe {
        rs2_w32u_call4(f, a, b, c, d)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::mem::transmute::<usize, extern "C" fn(usize, usize, usize, usize) -> usize>(f)(a, b, c, d)
    }
}

// (stdcall; esp is restored whatever the procedure pops)
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_w32u_call4",
    "rs2_w32u_call4:",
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
);

/// Callbacks with two, three and five arguments.
pub fn call4_2(f: usize, a: usize, b: usize) -> usize {
    call_n(f, &[a, b])
}

pub fn call4_3(f: usize, a: usize, b: usize, c: usize) -> usize {
    call_n(f, &[a, b, c])
}

pub fn call4_5(f: usize, a: usize, b: usize, c: usize, d: usize, e: usize) -> usize {
    call_n(f, &[a, b, c, d, e])
}

/// A callback with any number of arguments.
#[cfg(target_arch = "x86")]
pub fn call_n(f: usize, args: &[usize]) -> usize {
    unsafe { rs2_w32u_calln(f, args.len(), args.as_ptr()) }
}

/// (up to eight here: a callee leaves alone what it does not take)
#[cfg(target_arch = "x86_64")]
pub fn call_n(f: usize, args: &[usize]) -> usize {
    let mut a = [0; 8];
    a[..args.len()].copy_from_slice(args);
    type F = extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
    unsafe { core::mem::transmute::<usize, F>(f)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]) }
}

// rs2_w32u_calln(f, n, args): push args[n-1]..args[0], call f.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_w32u_calln",
    "rs2_w32u_calln:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov ecx, [ebp+12]",
    "mov esi, [ebp+16]",
    "2:",
    "test ecx, ecx",
    "jz 3f",
    "dec ecx",
    "push dword ptr [esi+ecx*4]",
    "jmp 2b",
    "3:",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_w32u_calln(f: usize, n: usize, args: *const usize) -> usize;
    fn rs2_w32u_call4(f: usize, a: usize, b: usize, c: usize, d: usize) -> usize;
}

/// Set the thread's last error, giving a value back.
pub fn fail<T>(e: u32, v: T) -> T {
    kern::set_last_error(e);
    v
}
