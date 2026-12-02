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

use alloc::vec::Vec;

use crate::pm::{WinIsWindow, WinPostMsg, WinSendMsg, WinWindowFromID};
use crate::wnd::{self, ClassName, POSTED, XSEND_A, XSEND_W};

/// The HWND of another process's window: its PM client window, tagged.
pub const TAG: u32 = 0x4000_0000;

/// PM message to a Win32 client window: whether its class and text are
/// those named by the system atoms in mp1 and mp2 (0: any; EMPTY: none).
pub const XQUERY: u32 = 0x0004_0000;
const EMPTY: u32 = 1;

const FID_CLIENT: u32 = 0x8008;
const HWND_DESKTOP: u32 = 1;

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(t: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.721"]
    fn WinDeleteAtom(t: u32, a: u32) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(t: u32, a: u32, buf: *mut u8, cch: u32) -> u32;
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

/// The PM client window of a tagged HWND that still exists.
pub fn pm(h: u32) -> Option<u32> {
    if h & 0xc000_0000 != TAG {
        return None;
    }
    let p = h & !TAG;
    (unsafe { WinIsWindow(crate::hab(), p) } != 0).then_some(p)
}

pub fn this_pid() -> u32 {
    let p: u32;
    unsafe { core::arch::asm!("mov {0}, dword ptr fs:[0x20]", out(reg) p, options(nostack, readonly)) };
    p
}

fn pm_class(h: u32) -> Vec<u8> {
    let mut b = [0u8; 64];
    let n = unsafe { WinQueryClassName(h, b.len() as i32, b.as_mut_ptr()) };
    b[..n.max(0) as usize].to_vec()
}

/// An atom for a name (0 for none), to be dropped with `unatom`.
fn atom(name: &[u8]) -> u32 {
    let z = crate::z(name);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) }
}

fn unatom(a: u32) {
    if a > EMPTY {
        unsafe { WinDeleteAtom(WinQuerySystemAtomTable(), a) };
    }
}

fn atom_name(a: u32) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a, b.as_mut_ptr(), b.len() as u32) };
    b[..(n as usize).min(b.len())].to_vec()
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
    let ca = class_name.as_deref().map_or(0, atom);
    let ta = match title {
        None => 0,
        Some(t) if t.is_empty() => EMPTY,
        Some(t) => atom(t),
    };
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
            skipping = TAG | client != after;
            continue;
        }
        if unsafe { WinSendMsg(client, XQUERY, ca, ta) } == 1 {
            found = TAG | client;
            break;
        }
    }
    unsafe { WinEndEnumWindows(e) };
    unatom(ca);
    unatom(ta);
    found
}

/// The owner's answer to XQUERY for its window `h`.
pub fn answer(h: u16, class: u32, title: u32) -> u32 {
    if class != 0 {
        let want = atom_name(class);
        let have = wnd::wnd(h).and_then(|w| wnd::class_name(w.class)).unwrap_or_default();
        if want.is_empty() || !want.eq_ignore_ascii_case(&have) {
            return 0;
        }
    }
    if title != 0 {
        let want = if title == EMPTY { Vec::new() } else { atom_name(title) };
        if !wnd::window_text(h).eq_ignore_ascii_case(&want) {
            return 0;
        }
    }
    1
}

/// SendMessage to another process's window: its thread runs the procedure.
pub fn send(p: u32, m: u32, wp: u32, lp: u32, wide: bool) -> u32 {
    if crate::dde::is_dde(m) {
        return crate::dde::send(p, m, wp, lp);
    }
    unsafe { WinSendMsg(p, if wide { XSEND_W } else { XSEND_A } | (m & 0xffff), wp, lp) }
}

pub fn post(p: u32, m: u32, wp: u32, lp: u32) -> bool {
    if crate::dde::is_dde(m) {
        return crate::dde::post(p, m, wp, lp);
    }
    unsafe { WinPostMsg(p, POSTED | (m & 0xffff), wp, lp) != 0 }
}

/// GetWindowThreadProcessId: (thread, process).
pub fn owner(p: u32) -> (u32, u32) {
    let (mut pid, mut tid) = (0, 0);
    unsafe { WinQueryWindowProcess(p, &mut pid, &mut tid) };
    (tid, pid)
}
