//! What W32USER needs from outside it: W32KERN's calls, and the host.
//!
//! W32USER serves two kinds of process. A Win32 program's has W32KERN
//! (KERNEL32), whose calls are found when first used. A Windows 3.x
//! program's has WIN16 instead, which is a facade over W32USER: it
//! registers itself as the host (`Rs2W32UserHost`), which calls the
//! program's 16-bit procedures, runs the task's side of the message
//! loop, and finds resources in NE modules. With neither, the calls
//! here do without (no last error, no resources).

use crate::Global;
use crate::pm::QMsg;

/// WIN16's side of W32USER, filled in by WIN16.
#[repr(C)]
pub struct Host {
    /// Call a 16-bit procedure with a message in its 32-bit form:
    /// `kind` 0 for a window, dialog or timer procedure (hwnd, msg,
    /// wParam, lParam), 1 for a hook procedure (hook type, code,
    /// wParam, lParam).
    pub call16: unsafe extern "C" fn(kind: u32, far: u32, a: usize, b: usize, c: usize, d: usize) -> usize,
    /// Each pass of GetMessage and PeekMessage (`waiting`: the queue is
    /// empty and the caller will wait or yield).
    pub poll: unsafe extern "C" fn(waiting: u32),
    /// Run `f(arg)`, a wait for messages, letting the task's other
    /// threads run meanwhile.
    pub wait: unsafe extern "C" fn(f: unsafe extern "C" fn(*mut u8), arg: *mut u8),
    /// A PM queue message for no window of W32USER's: 1 if the host
    /// took it.
    pub foreign: unsafe extern "C" fn(q: *const QMsg) -> u32,
    /// A message sent to a window that is not W32USER's (another task's,
    /// or 0xFFFF for all top-level windows): 1 and `*r` set if the host
    /// delivered it.
    pub send_foreign: unsafe extern "C" fn(h: u32, m: u32, wp: usize, lp: usize, r: *mut usize) -> u32,
    /// A message a hook of `kind` sees (WH_GETMESSAGE as GetMessage gives
    /// it, WH_CALLWNDPROC as it is sent), for the host's system-wide
    /// hooks in other processes.
    pub observe: unsafe extern "C" fn(kind: i32, m: *const crate::wnd::Msg),
    /// Global memory (the common dialogs' hDevMode, hDevNames): `op` 0
    /// GlobalAlloc(flags, n), 1 GlobalLock(h) (a flat pointer), 2
    /// GlobalSize(h), 3 GlobalReAlloc(h, n, flags), 4 GlobalUnlock(h).
    pub global: unsafe extern "C" fn(op: u32, h: usize, n: usize, flags: u32) -> usize,
    /// A resource of a module (an NE one): type, name (an ID below
    /// 0x10000, else a UTF-16 string) as FindResourceW takes them; its
    /// bytes in Win32's form (menus, dialogs, string tables and
    /// accelerators converted) and `*len`, 0 for none.
    pub resource: unsafe extern "C" fn(hinst: usize, ty: usize, name: usize, len: *mut u32) -> usize,
    /// A PM message for a window that W32USER does not translate (the
    /// host's: PM DDE, the clipboard's, other tasks' messages): 1 and
    /// (message, wParam, lParam) in `out` if it is a Windows message.
    pub translate: unsafe extern "C" fn(hwnd: u32, q: *const QMsg, out: *mut usize) -> u32,
    /// PM messages `base | msg` the host's other tasks post (0: none),
    /// looked at by PeekMessage with a range.
    pub posted_base: u32,
    /// Flags: 1, every thread uses the first thread's queue (a Windows
    /// task's threads take turns).
    pub flags: u32,
    /// The task's module (GetModuleHandle(NULL)).
    pub hinst: usize,
}

static HOST: Global<Option<&'static Host>> = Global::new(None);

pub fn host() -> Option<&'static Host> {
    *HOST.get()
}

/// Rs2W32UserHost(host): WIN16 makes itself the host (once, at InitTask).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32UserHost(h: *const Host) -> u32 {
    *HOST.get() = unsafe { h.as_ref() };
    1
}

/// One queue for the process (a Windows task).
pub fn one_queue() -> bool {
    host().is_some_and(|h| h.flags & 1 != 0)
}

// ---- W32KERN, when there is one ----

const NAMES: [&[u8]; 20] = [
    b"SetLastError\0",
    b"GetModuleHandleA\0",
    b"FindResourceW\0",
    b"LoadResource\0",
    b"SizeofResource\0",
    b"GlobalAlloc\0",
    b"GlobalSize\0",
    b"WaitForMultipleObjectsEx\0",
    b"GetModuleFileNameA\0",
    b"GlobalLock\0",
    b"GlobalReAlloc\0",
    b"GlobalUnlock\0",
    b"GlobalFree\0",
    b"GetPrivateProfileStringA\0",
    b"WritePrivateProfileStringA\0",
    b"SearchPathA\0",
    b"GetStartupInfoA\0",
    b"GetWindowsDirectoryA\0",
    b"MapViewOfFile\0",
    b"UnmapViewOfFile\0",
];

/// The addresses found: 0 not looked for yet, 1 absent.
static PROCS: Global<[usize; 20]> = Global::new([0; 20]);

fn proc_(i: usize) -> Option<usize> {
    // A Windows task has no W32KERN of its own: one a Win32 program has
    // loaded is found all the same (DosQueryModuleHandle is the
    // system's), and its calls want a Win32 thread (SetLastError faulted
    // in DDESRV16 started by DDECLI32).
    if host().is_some() {
        return None;
    }
    let t = PROCS.get();
    if t[i] == 0 {
        let mut hmod = 0;
        let mut a = 0usize;
        let ok = unsafe { os2::DosQueryModuleHandle(b"W32KERN\0".as_ptr(), &mut hmod) } == 0 && unsafe { os2::DosQueryProcAddr(hmod, 0, NAMES[i].as_ptr(), &mut a) } == 0;
        t[i] = if ok && a > 1 { a } else { 1 };
    }
    (t[i] > 1).then_some(t[i])
}

macro_rules! kern {
    ($i:expr, fn($($t:ty),*) -> $r:ty) => {
        proc_($i).map(|a| unsafe { core::mem::transmute::<usize, unsafe extern "stdcall" fn($($t),*) -> $r>(a) })
    };
}

pub fn set_last_error(e: u32) {
    if let Some(f) = kern!(0, fn(u32) -> ()) {
        unsafe { f(e) };
    }
}

/// GetModuleHandle(NULL): the program's module.
pub fn exe() -> usize {
    if let Some(h) = host() {
        return h.hinst;
    }
    kern!(1, fn(*const u8) -> usize).map_or(0, |f| unsafe { f(core::ptr::null()) })
}

/// A resource's bytes (FindResourceW, LoadResource, SizeofResource).
pub fn resource(hinst: usize, name: *const u16, ty: *const u16) -> Option<&'static [u8]> {
    if let Some(h) = host() {
        let mut n = 0;
        let p = unsafe { (h.resource)(hinst, ty as usize, name as usize, &mut n) };
        return (p != 0).then(|| unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) });
    }
    let find = kern!(2, fn(usize, *const u16, *const u16) -> usize)?;
    let load = kern!(3, fn(usize, usize) -> usize)?;
    let size = kern!(4, fn(usize, usize) -> u32)?;
    unsafe {
        let r = find(hinst, name, ty);
        if r == 0 {
            return None;
        }
        let p = load(hinst, r);
        let n = size(hinst, r);
        (p != 0).then(|| core::slice::from_raw_parts(p as *const u8, n as usize))
    }
}

/// GlobalAlloc (the clipboard's handles, the common dialogs'): the
/// host's or W32KERN's; 0 with neither.
pub fn global_alloc(flags: u32, n: usize) -> usize {
    if let Some(h) = host() {
        return unsafe { (h.global)(0, 0, n, flags) };
    }
    kern!(5, fn(u32, usize) -> usize).map_or(0, |f| unsafe { f(flags, n) })
}

pub fn global_size(g: usize) -> usize {
    if let Some(h) = host() {
        return unsafe { (h.global)(2, g, 0, 0) };
    }
    kern!(6, fn(usize) -> usize).map_or(0, |f| unsafe { f(g) })
}

/// GlobalLock: the block's address (0 for none).
pub fn global_lock(g: usize) -> usize {
    if g == 0 {
        return 0;
    }
    if let Some(h) = host() {
        return unsafe { (h.global)(1, g, 0, 0) };
    }
    kern!(9, fn(usize) -> usize).map_or(0, |f| unsafe { f(g) })
}

pub fn global_unlock(g: usize) {
    if let Some(h) = host() {
        unsafe { (h.global)(4, g, 0, 0) };
        return;
    }
    if let Some(f) = kern!(11, fn(usize) -> u32) {
        unsafe { f(g) };
    }
}

pub fn global_realloc(g: usize, n: usize, flags: u32) -> usize {
    if let Some(h) = host() {
        return unsafe { (h.global)(3, g, n, flags) };
    }
    kern!(10, fn(usize, usize, u32) -> usize).map_or(0, |f| unsafe { f(g, n, flags) })
}

/// GlobalFree (W32KERN's: a Win32 program's blocks).
/// GetPrivateProfileStringA(section, key, "", buffer, size, file): the
/// length (None without W32KERN).
pub fn private_profile_string(sec: *const u8, key: *const u8, file: *const u8, buf: &mut [u8]) -> Option<usize> {
    let f = kern!(13, fn(*const u8, *const u8, *const u8, *mut u8, u32, *const u8) -> u32)?;
    Some(unsafe { f(sec, key, b"\0".as_ptr(), buf.as_mut_ptr(), buf.len() as u32, file) } as usize)
}

/// WritePrivateProfileStringA(section, key, value (null: delete), file).
pub fn write_private_profile_string(sec: *const u8, key: *const u8, value: *const u8, file: *const u8) {
    if let Some(f) = kern!(14, fn(*const u8, *const u8, *const u8, *const u8) -> i32) {
        unsafe { f(sec, key, value, file) };
    }
}

/// SearchPathA(NULL, name, ".EXE", ...): where Windows would find a
/// program.
pub fn search_path(name: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    let f = kern!(15, fn(*const u8, *const u8, *const u8, u32, *mut u8, *mut *mut u8) -> u32)?;
    let z = crate::z(name);
    let mut b = [0u8; 260];
    let n = unsafe { f(core::ptr::null(), z.as_ptr(), b".EXE\0".as_ptr(), 260, b.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    (n > 0 && n < 260).then(|| b[..n].to_vec())
}

pub fn global_free(g: usize) {
    if g == 0 || host().is_some() {
        return;
    }
    if let Some(f) = kern!(12, fn(usize) -> usize) {
        unsafe { f(g) };
    }
}

/// MapViewOfFile (0 without W32KERN) and UnmapViewOfFile.
pub fn map_view(h: u32, access: u32, off_hi: u32, off_lo: u32, n: usize) -> usize {
    kern!(18, fn(u32, u32, u32, u32, usize) -> usize).map_or(0, |f| unsafe { f(h, access, off_hi, off_lo, n) })
}

pub fn unmap_view(p: usize) {
    if let Some(f) = kern!(19, fn(usize) -> i32) {
        unsafe { f(p) };
    }
}

/// GetWindowsDirectoryA (None without W32KERN).
pub fn windows_dir() -> Option<alloc::vec::Vec<u8>> {
    let f = kern!(17, fn(*mut u8, u32) -> u32)?;
    let mut b = [0u8; 260];
    let n = unsafe { f(b.as_mut_ptr(), 260) } as usize;
    (n > 0 && n < 260).then(|| b[..n].to_vec())
}

/// The show state (SW_*) the program's starter asked for in its
/// STARTUPINFO, if it did.
pub fn startup_show() -> Option<u32> {
    let f = kern!(16, fn(*mut usize) -> ())?;
    // STARTUPINFO: dwFlags and wShowWindow.
    let mut si = [0usize; 17];
    unsafe { f(si.as_mut_ptr()) };
    let si = si.as_ptr() as usize;
    (crate::rd32(si, crate::at(44, 60)) & 1 != 0).then_some(crate::rd32(si, crate::at(48, 64)) & 0xffff)
}

/// WaitForMultipleObjectsEx; WAIT_TIMEOUT without W32KERN.
pub fn wait_objects(n: u32, hs: *const usize, all: i32, timeout: u32, alertable: i32) -> u32 {
    kern!(7, fn(u32, *const usize, i32, u32, i32) -> u32).map_or(0x102, |f| unsafe { f(n, hs, all, timeout, alertable) })
}

pub fn module_file_name(h: usize, b: usize, n: u32) -> u32 {
    kern!(8, fn(usize, usize, u32) -> u32).map_or(0, |f| unsafe { f(h, b, n) })
}

/// Milliseconds since the system started.
pub fn tick_count() -> u32 {
    let mut v = 0u32;
    unsafe { os2::DosQuerySysInfo(14, 14, &mut v, 4) };
    v
}

// ---- The process code page ----

use crate::cptab::{CP1252, CP437, CP850};

static PROCESS_CP: Global<u32> = Global::new(0);

/// A Windows 3.x task's text is in Windows' ANSI code page (1252), not
/// the process's (a Win32 program's ANSI here): its strings, resources and
/// fonts were made for it.
fn ansi() -> bool {
    host().is_some()
}

/// The task's text code page as Unicode.
fn text_table() -> &'static [u16; 128] {
    if ansi() { &CP1252 } else { table() }
}

/// The PM code page's byte for each ANSI byte 0x80-0xFF (the nearest
/// character where it has none: quotes, dashes, the bullet...).
static TO_PM: Global<Option<[u8; 128]>> = Global::new(None);

fn to_pm_table() -> &'static [u8; 128] {
    TO_PM.get().get_or_insert_with(|| {
        let pm = table();
        core::array::from_fn(|i| {
            let c = CP1252[i];
            if let Some(j) = pm.iter().position(|&x| x == c) {
                return j as u8 + 0x80;
            }
            nearest(c)
        })
    })
}

/// The PM code page's nearest byte to a character it lacks; '?' where
/// there is none.
fn nearest(c: u16) -> u8 {
    match c {
        0x2018 | 0x2019 | 0x201a | 0x2032 | 0x2039 | 0x203a => b'\'',
        0x201c | 0x201d | 0x201e | 0x2033 => b'"',
        0x2010..=0x2015 | 0x2212 => b'-',
        0x2026 => b'.',
        0x2022 => table().iter().position(|&x| x == 0x00b7).map_or(b'*', |j| j as u8 + 0x80),
        0x2002 | 0x2003 | 0x2009 => b' ',
        0x02c6 => b'^',
        0x02dc => b'~',
        0x2020 | 0x2021 => b'+',
        0x2030 => b'%',
        0x20ac => b'E',
        0x2122 => b'T',
        0x0160 => b'S',
        0x0161 => b's',
        0x017d => b'Z',
        0x017e => b'z',
        0x0152 => b'O',
        0x0153 => b'o',
        0x0178 => b'Y',
        _ => b'?',
    }
}

/// The byte GPI's character strings draw nearest to a character the
/// page lacks: PM's fonts have the bullet at BEL.
pub fn nearest_glyph(c: u16) -> u8 {
    if c == 0x2022 { 7 } else { nearest(c) }
}

/// A byte of the task's text that PM's code page lacks, as its
/// character: a Windows 3.x task's quotes, dashes, bullet...
pub fn not_pm(b: u8) -> Option<u16> {
    if b < 0x80 || !ansi() {
        return None;
    }
    let c = CP1252[(b - 0x80) as usize];
    (c != 0xfffd && !table().contains(&c)).then_some(c)
}

/// A Windows 3.x task's text as PM draws it (the process's code page);
/// others' as it is.
pub fn to_pm(s: &[u8]) -> alloc::vec::Vec<u8> {
    if !ansi() {
        return s.to_vec();
    }
    ansi_to_pm(s)
}

/// ANSI (1252) text in PM's code page.
pub fn ansi_to_pm(s: &[u8]) -> alloc::vec::Vec<u8> {
    let t = to_pm_table();
    s.iter().map(|&b| if b < 0x80 { b } else { t[(b - 0x80) as usize] }).collect()
}

/// A character from PM (keyboard, PM's own texts) in the task's code page.
pub fn from_pm(b: u8) -> u8 {
    if !ansi() { b } else { pm_to_ansi(b) }
}

/// A byte of PM's code page in ANSI (1252).
pub fn pm_to_ansi(b: u8) -> u8 {
    if b < 0x80 {
        return b;
    }
    let c = table()[(b - 0x80) as usize];
    CP1252.iter().position(|&x| x == c).map_or(b'?', |i| i as u8 + 0x80)
}

pub fn from_pm_str(s: &[u8]) -> alloc::vec::Vec<u8> {
    s.iter().map(|&b| from_pm(b)).collect()
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.291"]
    fn DosQueryCp(cb: u32, cps: *mut u32, pcb: *mut u32) -> u32;
}

/// The process's code page table (437 or 850; others are treated as
/// 850), as W32KERN's MultiByteToWideChar uses for CP_ACP.
fn table() -> &'static [u16; 128] {
    let c = PROCESS_CP.get();
    if *c == 0 {
        let mut cps = [0u32; 4];
        let mut n = 0;
        *c = if unsafe { DosQueryCp(16, cps.as_mut_ptr(), &mut n) } == 0 && cps[0] == 437 { 437 } else { 850 };
    }
    if *c == 437 { &CP437 } else { &CP850 }
}

/// The process's OEM code page (437 or 850).
pub fn oem_cp() -> u32 {
    table();
    *PROCESS_CP.get()
}

pub fn byte_to_wide(b: u8) -> u16 {
    if b < 0x80 { b as u16 } else { text_table()[(b - 0x80) as usize] }
}

/// The task's byte for a character, if its code page has it.
pub fn exact_byte(c: u16) -> Option<u8> {
    if c < 0x80 {
        return Some(c as u8);
    }
    text_table().iter().position(|&x| x == c).map(|i| i as u8 + 0x80)
}

/// The task's byte for a character, or the nearest one's.
pub fn wide_to_byte(c: u16) -> u8 {
    exact_byte(c).unwrap_or_else(|| if ansi() { b'?' } else { nearest(c) })
}

// ---- The host's side of the message loop ----

/// Each pass of GetMessage and PeekMessage (`waiting`: nothing queued).
pub fn poll(waiting: bool) {
    if let Some(h) = host() {
        unsafe { (h.poll)(waiting as u32) };
    }
}

/// Run `f`, a wait for messages, as the host lets its other threads run.
pub fn wait<T, F: FnOnce() -> T>(f: F) -> T {
    let Some(h) = host() else { return f() };
    struct Ctx<F, T> {
        f: Option<F>,
        r: Option<T>,
    }
    unsafe extern "C" fn tramp<F: FnOnce() -> T, T>(a: *mut u8) {
        let c = unsafe { &mut *(a as *mut Ctx<F, T>) };
        if let Some(f) = c.f.take() {
            c.r = Some(f());
        }
    }
    let mut c = Ctx { f: Some(f), r: None };
    unsafe { (h.wait)(tramp::<F, T>, &mut c as *mut Ctx<F, T> as *mut u8) };
    c.r.take().expect("host wait ran its function")
}

/// A PM queue message for no window of ours: whether the host took it.
pub fn foreign(q: &QMsg) -> bool {
    host().is_some_and(|h| unsafe { (h.foreign)(q) } != 0)
}

/// A message for a window not ours: the host's answer, if it took it.
pub fn send_foreign(hwnd: u32, m: u32, wp: usize, lp: usize) -> Option<usize> {
    let h = host()?;
    let mut r = 0;
    (unsafe { (h.send_foreign)(hwnd, m, wp, lp, &mut r) } != 0).then_some(r)
}

/// Tell the host of a message a hook of `kind` sees.
pub fn observe(kind: i32, m: &crate::wnd::Msg) {
    if let Some(h) = host() {
        unsafe { (h.observe)(kind, m) };
    }
}

/// The host's translation of a PM message W32USER does not know.
pub fn translate(h: u16, q: &QMsg) -> Option<(u16, usize, usize)> {
    let hst = host()?;
    let mut out = [0usize; 3];
    (unsafe { (hst.translate)(h as u32, q, out.as_mut_ptr()) } != 0).then_some((out[0] as u16, out[1], out[2]))
}

/// The host's other tasks' posted messages' base.
pub fn posted_base() -> Option<u32> {
    host().map(|h| h.posted_base).filter(|&b| b != 0)
}
