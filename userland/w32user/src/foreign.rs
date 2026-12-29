//! Other processes' windows.
//!
//! A Win32 HWND is a small number in its own process's table, so another
//! process's window has none there. FindWindow finds one through PM (every
//! Win32 window has a PM client window, and PM's windows are the system's)
//! and gives it as `TAG | the PM client`, which no window of ours has.
//! SendMessage, PostMessage, IsWindow and GetWindowThreadProcessId take it.
//! Messages go as they are (wParam, lParam), so only messages whose
//! parameters are not pointers mean the same in the other process; DDE's
//! are translated (dde.rs).
//! Firebird's local protocol asks its server's window so for the shared
//! memory to use; programs that run once look for their first copy so.
//!
//! A window's HWND is unique in the system: W32USER takes it from a table
//! in named shared memory (`\SHAREMEM\W32\HWNDS`) that maps each HWND to
//! its PM client window, so a handle passed to another process as a
//! number (Firebird's client gives its server its event window's) is that
//! window there too. Beside each HWND the table has its class name and
//! title (hashed), so FindWindow asks nobody: as on Windows, a program
//! that does not answer messages (or waits for the one that looks) does
//! not hold it up. WM_COPYDATA to another process's window copies its
//! data into shared memory the receiver takes (XCOPY), as Windows does.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::pm::{WinIsWindow, WinPostMsg, WinSendMsg, WinWindowFromID};
use crate::wnd::{self, ClassName, POSTED, XSEND_A, XSEND_W};

/// The HWND of another process's window: its PM client window, tagged.
pub const TAG: u32 = 0x4000_0000;

/// PM message: WM_COPYDATA from another process (mp1 the sender's HWND,
/// mp2 shared memory with the COPYDATASTRUCT and the data after it).
pub const XCOPY: u32 = 0x0005_0000;
const W_COPYDATA: u32 = 0x004a;

const FID_CLIENT: u32 = 0x8008;
const HWND_DESKTOP: u32 = 1;

unsafe extern "C" {
    #[link_name = "PMWIN.702"]
    fn WinBeginEnumWindows(h: u32) -> u32;
    #[link_name = "PMWIN.756"]
    fn WinGetNextWindow(e: u32) -> u32;
    #[link_name = "PMWIN.737"]
    fn WinEndEnumWindows(e: u32) -> u32;
    #[link_name = "PMWIN.838"]
    fn WinQueryWindowProcess(h: u32, pid: *mut u32, tid: *mut u32) -> u32;
    #[link_name = "PMWIN.805"]
    fn WinQueryClassName(h: u32, cch: i32, buf: *mut u8) -> i32;
}

/// The PM client window of another process's window: a tagged HWND, or
/// one of the system's HWNDs that is not this process's.
pub fn pm(h: u32) -> Option<u32> {
    if h & 0xc000_0000 == TAG {
        let p = h & !TAG;
        return (unsafe { WinIsWindow(crate::hab(), p) } != 0).then_some(p);
    }
    if h > 0xffff || crate::wnd::wnd(h as u16).is_some() {
        return None;
    }
    let e = slot(h as u16)?.client.load(Ordering::Acquire);
    (e != 0 && unsafe { WinIsWindow(crate::hab(), e) } != 0).then_some(e)
}

// ---- The system's HWNDs ----

const FIRST: u16 = 0x4004;
const SLOTS: usize = (0xfffc - FIRST as usize) / 4 + 1;

/// A window in the table: its PM client window (0: the HWND is free), and
/// the [`hash`]es of its class name and title.
struct Slot {
    client: AtomicU32,
    class: AtomicU32,
    title: AtomicU32,
}

/// A name without regard to case (0 is nobody's).
fn hash(name: &[u8]) -> u32 {
    let h = name.iter().fold(0x811c_9dc5u32, |h, c| (h ^ c.to_ascii_lowercase() as u32).wrapping_mul(0x0100_0193));
    h.max(1)
}

fn table() -> Option<&'static [Slot]> {
    static AT: AtomicU32 = AtomicU32::new(0);
    let mut p = AT.load(Ordering::Acquire);
    if p == 0 {
        let name = b"\\SHAREMEM\\W32\\HWNDS\0";
        let mut m: *mut u8 = core::ptr::null_mut();
        let size = (SLOTS * size_of::<Slot>()) as u32;
        // Zeroed: every HWND free. ERROR_ALREADY_EXISTS: another process's.
        let rc = unsafe { os2::DosAllocSharedMem(&mut m, name.as_ptr(), size, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT) };
        if rc == 183 {
            if unsafe { os2::DosGetNamedSharedMem(&mut m, name.as_ptr(), os2::PAG_READ | os2::PAG_WRITE) } != 0 {
                return None;
            }
        } else if rc != 0 {
            return None;
        }
        p = m as u32;
        AT.store(p, Ordering::Release);
    }
    Some(unsafe { core::slice::from_raw_parts(p as *const Slot, SLOTS) })
}

fn slot(h: u16) -> Option<&'static Slot> {
    if h < FIRST || (h - FIRST) % 4 != 0 {
        return None;
    }
    table()?.get(((h - FIRST) / 4) as usize)
}

/// A new window's HWND, from `start` on: one no window in the system has
/// (a slot whose PM window is gone is free again). None without the table.
pub fn alloc_hwnd(client: u32, start: u16) -> Option<u16> {
    let t = table()?;
    let first = if start < FIRST { 0 } else { ((start - FIRST) / 4) as usize % SLOTS };
    for k in 0..SLOTS {
        let i = (first + k) % SLOTS;
        let e = t[i].client.load(Ordering::Acquire);
        if (e == 0 || unsafe { WinIsWindow(crate::hab(), e) } == 0) && t[i].client.compare_exchange(e, client, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            t[i].class.store(0, Ordering::Release);
            t[i].title.store(0, Ordering::Release);
            return Some(FIRST + (i * 4) as u16);
        }
    }
    None
}

/// A window's HWND is free again.
pub fn free_hwnd(h: u16, client: u32) {
    if let Some(s) = slot(h) {
        let _ = s.client.compare_exchange(client, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// What FindWindow in other processes finds a window by.
pub fn set_class(h: u16, name: &[u8]) {
    if let Some(s) = slot(h) {
        s.class.store(hash(name), Ordering::Release);
    }
}

pub fn set_title(h: u16, title: &[u8]) {
    if let Some(s) = slot(h) {
        s.title.store(hash(title), Ordering::Release);
    }
}

/// The system's HWND of another process's PM client window, else tagged.
pub fn hwnd_of_pm(client: u32) -> u32 {
    if let Some(t) = table() {
        if let Some(i) = t.iter().position(|e| e.client.load(Ordering::Acquire) == client) {
            return (FIRST + (i * 4) as u16) as u32;
        }
    }
    TAG | client
}

pub use crate::this_pid;

fn pm_class(h: u32) -> Vec<u8> {
    let mut b = [0u8; 64];
    let n = unsafe { WinQueryClassName(h, b.len() as i32, b.as_mut_ptr()) };
    b[..n.max(0) as usize].to_vec()
}

/// FindWindow among other processes' top-level windows: the class by its
/// name (an atom is our own class's, by its name), the text if given.
pub fn find(class: Option<&ClassName>, title: Option<&[u8]>, after: u32) -> u32 {
    let class_name = match class {
        None => None,
        Some(ClassName::Name(n)) => Some(n.clone()),
        Some(ClassName::Atom(a)) => match wnd::find_class(&ClassName::Atom(*a), 0).and_then(wnd::class_name) {
            Some(n) => Some(n),
            None => return 0,
        },
    };
    let (class, title) = (class_name.as_deref().map(hash), title.map(hash));
    let me = this_pid();
    let mut skipping = after != 0;
    let mut found = 0;
    let e = unsafe { WinBeginEnumWindows(HWND_DESKTOP) };
    loop {
        let f = unsafe { WinGetNextWindow(e) };
        if f == 0 {
            break;
        }
        // A Win32 window: a client window under the desktop, or the client
        // of a frame (PM's standard frame or a Win32Frame).
        let client = if pm_class(f) == b"Win32Wnd" { f } else { unsafe { WinWindowFromID(f, FID_CLIENT) } };
        let (mut pid, mut tid) = (0, 0);
        if client == 0 || pm_class(client) != b"Win32Wnd" || unsafe { WinQueryWindowProcess(client, &mut pid, &mut tid) } == 0 || pid == me {
            continue;
        }
        if skipping {
            skipping = TAG | client != after && hwnd_of_pm(client) != after;
            continue;
        }
        let h = hwnd_of_pm(client);
        let Some(s) = (h <= 0xffff).then(|| slot(h as u16)).flatten() else { continue };
        if class.is_none_or(|c| c == s.class.load(Ordering::Acquire)) && title.is_none_or(|t| t == s.title.load(Ordering::Acquire)) {
            found = h;
            break;
        }
    }
    unsafe { WinEndEnumWindows(e) };
    found
}

/// SendMessage to another process's window: its thread runs the procedure.
pub fn send(p: u32, m: u32, wp: usize, lp: usize, wide: bool) -> usize {
    if crate::dde::is_dde(m) {
        return crate::dde::send(p, m, wp, lp);
    }
    // WM_COPYDATA's data goes in shared memory the receiver takes.
    if m & 0xffff == W_COPYDATA && lp != 0 {
        let crate::layout::CopyData { data, cb, p: src } = unsafe { (lp as *const crate::layout::CopyData).read_unaligned() };
        // (In 32-bit form there, whatever the two programs are.)
        let mut s: *mut u8 = core::ptr::null_mut();
        let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GETTABLE;
        if unsafe { os2::DosAllocSharedMem(&mut s, core::ptr::null(), 12 + cb.max(1), fl) } != 0 {
            return 0;
        }
        unsafe {
            let q = s as *mut u32;
            q.write(data as u32);
            q.add(1).write(cb);
            q.add(2).write(if cb != 0 && src != 0 { s as u32 + 12 } else { 0 });
            if cb != 0 && src != 0 {
                core::ptr::copy_nonoverlapping(src as *const u8, s.add(12), cb as usize);
            }
        }
        let r = unsafe { WinSendMsg(p, XCOPY, wp as u32, s as u32) };
        if crate::tracing() {
            let n = cb.min(40) as usize;
            let b = if src != 0 { unsafe { core::slice::from_raw_parts(src as *const u8, n) } } else { &[] };
            let mut hex = alloc::string::String::new();
            for x in b {
                hex.push_str(&alloc::format!("{x:02x}"));
            }
            crate::pm::trace(format_args!("W32 WM_COPYDATA to {p:#x} data {data:#x} cb {cb} -> {r:#x}: {hex}"));
        }
        unsafe { os2::DosFreeMem(s) };
        return r as usize;
    }
    unsafe { (WinSendMsg(p, if wide { XSEND_W } else { XSEND_A } | (m & 0xffff), wp as u32, lp as u32)) as usize }
}

/// The receiver's side of XCOPY: the shared data taken, the procedure
/// called with WM_COPYDATA, the data given back.
pub fn receive_copydata(h: u16, wp: usize, shared: u32) -> u32 {
    let got = unsafe { os2::DosGetSharedMem(shared as *mut u8, os2::PAG_READ | os2::PAG_WRITE) } == 0;
    let Some((p, uni)) = crate::wnd::wnd(h).map(|w| (w.proc_, w.unicode)) else { return 0 };
    let q = shared as usize;
    let cd = crate::layout::CopyData { data: crate::rd32(q, 0) as usize, cb: crate::rd32(q, 4), p: crate::rd32(q, 8) as usize };
    let r = crate::wnd::call_conv(p, uni, h, W_COPYDATA as u16, wp, &cd as *const _ as usize, false);
    if got {
        unsafe { os2::DosFreeMem(shared as *mut u8) };
    }
    r as u32
}

pub fn post(p: u32, m: u32, wp: usize, lp: usize) -> bool {
    if crate::dde::is_dde(m) {
        return crate::dde::post(p, m, wp, lp);
    }
    unsafe { WinPostMsg(p, POSTED | (m & 0xffff), wp as u32, lp as u32) != 0 }
}

/// GetWindowThreadProcessId: (thread, process).
pub fn owner(p: u32) -> (u32, u32) {
    let (mut pid, mut tid) = (0, 0);
    unsafe { WinQueryWindowProcess(p, &mut pid, &mut tid) };
    (tid, pid)
}
