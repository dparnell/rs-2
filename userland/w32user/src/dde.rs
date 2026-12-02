//! DDE between processes: WM_DDE_* to and from other processes' windows.
//!
//! A Win32 window of another process is `TAG | its PM client`
//! (foreign.rs). DDE messages to one, and to WIN16 tasks' windows, go as
//! WIN16's do between tasks (win16 `dde.rs`), so that Win32 programs,
//! WIN16 tasks and the DDEML of either talk to each other:
//!
//! - the PM message is `W16X | flags | the message`, mp1 the sender's PM
//!   window (`FLAG_HWND`), mp2 lParam as 16-bit words: atoms, the status
//!   of WM_DDE_ACK, WM_DDE_REQUEST's format;
//! - a memory block in lParam (WM_DDE_DATA's hData, WM_DDE_POKE's,
//!   WM_DDE_ADVISE's hOptions, WM_DDE_EXECUTE's hCommands) is copied into
//!   giveable shared memory, given to the receiver (`FLAG_GAVE_LO` /
//!   `_HI`) and named by its tiled selector, as WIN16's GMEM_DDESHARE
//!   blocks are (its size in the last 8 bytes, "W16S" and the size). The
//!   receiver copies it into a GlobalAlloc block of its own and lets the
//!   shared memory go;
//! - posted messages whose lParam Win32 packs (PackDDElParam: ACK, DATA,
//!   POKE, ADVISE) are unpacked on the way out (the sender's packed
//!   lParam freed) and packed again for the receiver. WM_DDE_ACK sent in
//!   answer to WM_DDE_INITIATE is not packed, as on Windows.
//!
//! Each side keeps what Windows would have done with the one block both
//! saw: the sender frees its block when the receiver acknowledges one it
//! was to free (fRelease, an advise's options) and is given its
//! WM_DDE_EXECUTE commands back with the ACK; the receiver's copy has
//! fRelease set (the receiver frees it) and is freed here if the receiver
//! refuses it (a negative ACK), or once its ACK of an execute names it.
//!
//! SendMessage(HWND_BROADCAST, WM_DDE_INITIATE) also goes to the other
//! processes' top-level windows (Win32 programs' and Windows tasks').

use alloc::vec::Vec;

use crate::Global;
use crate::pm::{WinPostMsg, WinSendMsg, WinWindowFromID};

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
    #[link_name = "DOSCALLS.303"]
    fn DosGiveSharedMem(p: *const u8, pid: u32, flags: u32) -> u32;
}

/// A Windows message between processes (WIN16's W16X).
pub const W16X: u32 = 0x0020_0000;
/// mp1 is the sender's PM window (wParam an HWND).
const FLAG_HWND: u32 = 0x0004_0000;
/// lParam's low (high) word is a block given to the receiver.
const FLAG_GAVE_LO: u32 = 0x0008_0000;
const FLAG_GAVE_HI: u32 = 0x0010_0000;
const FLAGS: u32 = FLAG_HWND | FLAG_GAVE_LO | FLAG_GAVE_HI;

pub const WM_DDE_INITIATE: u32 = 0x03e0;
pub const WM_DDE_TERMINATE: u32 = 0x03e1;
pub const WM_DDE_ADVISE: u32 = 0x03e2;
pub const WM_DDE_UNADVISE: u32 = 0x03e3;
pub const WM_DDE_ACK: u32 = 0x03e4;
pub const WM_DDE_DATA: u32 = 0x03e5;
pub const WM_DDE_REQUEST: u32 = 0x03e6;
pub const WM_DDE_POKE: u32 = 0x03e7;
pub const WM_DDE_EXECUTE: u32 = 0x03e8;

/// DDEDATA's and DDEPOKE's fRelease, DDEDATA's and DDEADVISE's fAckReq.
pub const F_RELEASE: u16 = 0x2000;
pub const F_ACKREQ: u16 = 0x8000;
pub const F_RESPONSE: u16 = 0x1000;
pub const F_DEFERUPD: u16 = 0x4000;
pub const DDE_FACK: u32 = 0x8000;

const FID_CLIENT: u32 = 0x8008;
const HWND_DESKTOP: u32 = 1;
const GMEM_MOVEABLE_DDESHARE: u32 = 0x2002;

const SHARE_TAIL: u32 = 8;
const SHARE_MAGIC: u32 = 0x5336_3157;

pub fn is_dde(m: u32) -> bool {
    (WM_DDE_INITIATE..=WM_DDE_EXECUTE).contains(&(m & 0xffff))
}

/// Is a PM message a Windows message from another process (W16X)?
pub fn is_w16x(msg: u32) -> bool {
    msg & W16X != 0 && msg & !(W16X | FLAGS | 0xffff) == 0
}

/// The PM message range of W16X messages (PeekMessage with a range).
pub fn range(lo: u32) -> (u32, u32) {
    (W16X | lo.min(0xffff), W16X | 0x001f_ffff)
}

/// What each side still has to do about a block (see above).
#[derive(Default)]
struct Pending {
    /// Sent DATA, POKE or ADVISE: (to, item, our block, free it on a
    /// positive ACK).
    out: Vec<(u32, u16, u32, bool)>,
    /// Sent EXECUTE: (to, the selector given, our commands).
    out_exec: Vec<(u32, u16, u32)>,
    /// Received DATA, POKE or ADVISE: (from, item, our copy), freed on a
    /// negative ACK.
    in_copy: Vec<(u32, u16, u32)>,
    /// Received EXECUTE: (from, our copy, the selector given).
    in_exec: Vec<(u32, u32, u16)>,
    /// Posted messages translated: (msg, mp1, mp2, time) and the result
    /// (PeekMessage looks at a message before GetMessage takes it).
    seen: Vec<((u32, u32, u32, u32), (u16, u32, u32))>,
}

static PENDING: Global<Option<Pending>> = Global::new(None);

fn pending() -> &'static mut Pending {
    PENDING.get().get_or_insert_with(Pending::default)
}

fn this_pid() -> u32 {
    crate::foreign::this_pid()
}

fn window_pid(pm: u32) -> u32 {
    let (mut p, mut t) = (0, 0);
    unsafe { WinQueryWindowProcess(pm, &mut p, &mut t) };
    p
}

fn pm_class(h: u32) -> Vec<u8> {
    let mut b = [0u8; 32];
    let n = unsafe { WinQueryClassName(h, b.len() as i32, b.as_mut_ptr()) };
    b[..n.max(0) as usize].to_vec()
}

/// Is a PM window one that speaks Windows' DDE (a Win32 program's or a
/// Windows task's)?
pub fn is_peer(pm: u32) -> bool {
    let c = pm_class(pm);
    c == b"Win32Wnd" || c == b"Win16Wnd"
}

/// The PM window of an HWND given as wParam (ours, or another
/// process's).
fn pm_of(h: u32) -> u32 {
    if let Some(p) = crate::foreign::pm(h) {
        return p;
    }
    crate::wnd::wnd(crate::wnd::hw(h)).map_or(0, |w| w.client)
}

/// The HWND for the PM window in mp1: our window's, else another
/// process's (tagged).
fn hwnd_for(pm: u32) -> u32 {
    let h = crate::wnd::hwnd_of(pm);
    if h != 0 { h as u32 } else { crate::foreign::TAG | pm }
}

fn sel_flat(sel: u16) -> *mut u8 {
    (((sel as u32) >> 3) << 16) as *mut u8
}

/// A copy of block `g` in giveable shared memory given to process `pid`:
/// its selector (0 if that failed).
fn give_copy(g: u32, pid: u32) -> u16 {
    let n = crate::kern::global_size(g);
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return 0;
    }
    let room = (n + SHARE_TAIL).next_multiple_of(0x10000);
    let mut s: *mut u8 = core::ptr::null_mut();
    let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE | os2::OBJ_TILE;
    if unsafe { os2::DosAllocSharedMem(&mut s, core::ptr::null(), room, fl) } != 0 {
        crate::kern::global_unlock(g);
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(p as *const u8, s, n as usize);
        let t = s.add((room - SHARE_TAIL) as usize) as *mut u32;
        t.write_unaligned(SHARE_MAGIC);
        t.add(1).write_unaligned(n);
    }
    crate::kern::global_unlock(g);
    let given = unsafe { DosGiveSharedMem(s, pid, os2::PAG_READ | os2::PAG_WRITE) } == 0;
    // The receiver's now: ours goes.
    unsafe { os2::DosFreeMem(s) };
    if !given || (s as u32) >= 0x2000_0000 {
        return 0;
    }
    (((s as u32) >> 16) << 3 | 7) as u16
}

/// A block another process gave us (`sel`): a GlobalAlloc block of ours
/// with its bytes; the shared memory goes.
fn take_given(sel: u16) -> u32 {
    let p = sel_flat(sel);
    let (mut cb, mut fl) = (0x10000u32, 0u32);
    if unsafe { os2::DosQueryMem(p, &mut cb, &mut fl) } != 0 {
        return 0;
    }
    let mut n = cb;
    if cb >= SHARE_TAIL {
        let t = unsafe { p.add((cb - SHARE_TAIL) as usize) } as *const u32;
        let (magic, size) = unsafe { (t.read_unaligned(), t.add(1).read_unaligned()) };
        if magic == SHARE_MAGIC && size + SHARE_TAIL <= cb {
            n = size;
        }
    }
    let g = crate::kern::global_alloc(GMEM_MOVEABLE_DDESHARE, n.max(1));
    let q = crate::kern::global_lock(g);
    if q != 0 {
        unsafe { core::ptr::copy_nonoverlapping(p, q as *mut u8, n as usize) };
        crate::kern::global_unlock(g);
    }
    unsafe { os2::DosFreeMem(p) };
    g
}

/// A block's first word (DDEDATA's, DDEPOKE's or DDEADVISE's flags).
pub fn block_flags(g: u32) -> u16 {
    let p = crate::kern::global_lock(g);
    if p == 0 || crate::kern::global_size(g) < 2 {
        return 0;
    }
    let f = unsafe { (p as *const u16).read_unaligned() };
    crate::kern::global_unlock(g);
    f
}

fn set_block_flags(g: u32, f: u16) {
    let p = crate::kern::global_lock(g);
    if p != 0 && crate::kern::global_size(g) >= 2 {
        unsafe { (p as *mut u16).write_unaligned(f) };
    }
    crate::kern::global_unlock(g);
}

/// SendMessage of a DDE message to another process's window `to` (PM's
/// client window): WM_DDE_INITIATE, the ACK that answers it.
pub fn send(to: u32, m: u32, wp: u32, lp: u32) -> u32 {
    if !is_peer(to) {
        return 0;
    }
    unsafe { WinSendMsg(to, W16X | FLAG_HWND | (m & 0xffff), pm_of(wp), lp) }
}

/// PostMessage of a DDE message to another process's window `to`.
pub fn post(to: u32, m: u32, wp: u32, lp: u32) -> bool {
    let m = m & 0xffff;
    if !is_peer(to) {
        return false;
    }
    let pid = window_pid(to);
    let mut msg = W16X | FLAG_HWND | m;
    let p = pending();
    // What to note once it is posted.
    let mut out = None;
    let mut out_exec = None;
    let mut free_now = 0;
    let mp2 = match m {
        WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE => {
            let (g, item) = crate::user2::unpack_dde(m, lp);
            let mut s = 0;
            if g != 0 {
                s = give_copy(g, pid);
                if s == 0 {
                    return false;
                }
                msg |= FLAG_GAVE_LO;
                let fl = block_flags(g);
                match m {
                    WM_DDE_DATA if fl & F_ACKREQ != 0 => out = Some((to, item as u16, g, fl & F_RELEASE != 0)),
                    WM_DDE_DATA if fl & F_RELEASE != 0 => free_now = g,
                    WM_DDE_DATA => {}
                    WM_DDE_POKE => out = Some((to, item as u16, g, fl & F_RELEASE != 0)),
                    _ => out = Some((to, item as u16, g, true)),
                }
            }
            s as u32 | (item & 0xffff) << 16
        }
        WM_DDE_EXECUTE => {
            let s = give_copy(lp, pid);
            if s == 0 {
                return false;
            }
            msg |= FLAG_GAVE_HI;
            out_exec = Some((to, s, lp));
            (s as u32) << 16
        }
        WM_DDE_ACK => {
            let (st, hi) = crate::user2::unpack_dde(m, lp);
            // The commands of an execute it acknowledges: the sender's
            // selector back, our copy freed.
            let hi16 = match p.in_exec.iter().position(|e| e.0 == to && e.1 == hi && hi != 0) {
                Some(i) => {
                    let (_, copy, sel) = p.in_exec.remove(i);
                    crate::kern::global_free(copy);
                    sel
                }
                None => {
                    // A refused block: ours to free.
                    if let Some(i) = p.in_copy.iter().position(|e| e.0 == to && e.1 == hi as u16) {
                        let (_, _, copy) = p.in_copy.remove(i);
                        if st & DDE_FACK == 0 {
                            crate::kern::global_free(copy);
                        }
                    }
                    hi as u16
                }
            };
            (st & 0xffff) | (hi16 as u32) << 16
        }
        _ => lp,
    };
    let ok = unsafe { WinPostMsg(to, msg, pm_of(wp), mp2) } != 0;
    if ok {
        if let Some(o) = out {
            p.out.push(o);
        }
        if let Some(o) = out_exec {
            p.out_exec.push(o);
        }
        if free_now != 0 {
            crate::kern::global_free(free_now);
        }
        if matches!(m, WM_DDE_ACK | WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE) {
            crate::user2::FreeDDElParam(m, lp);
        }
    }
    ok
}

/// A W16X message as the Windows message (message, wParam, lParam):
/// `posted` with the PM queue message's time, or sent (None).
pub fn incoming(msg: u32, mp1: u32, mp2: u32, posted: Option<u32>) -> (u16, u32, u32) {
    let m = msg & 0xffff;
    let wp = if msg & FLAG_HWND != 0 { hwnd_for(mp1) } else { mp1 };
    let Some(time) = posted else { return (m as u16, wp, mp2) };
    let key = (msg, mp1, mp2, time);
    let p = pending();
    if let Some(r) = p.seen.iter().find(|s| s.0 == key) {
        return r.1;
    }
    let (lo, hi) = (mp2 as u16, (mp2 >> 16) as u16);
    let lp = match m {
        WM_DDE_ACK => {
            // Our execute's commands, given back.
            let h = match p.out_exec.iter().position(|e| e.0 == mp1 && e.1 == hi) {
                Some(i) => p.out_exec.remove(i).2,
                None => {
                    if let Some(i) = p.out.iter().position(|e| e.0 == mp1 && e.1 == hi) {
                        let (_, _, g, release) = p.out.remove(i);
                        if lo as u32 & DDE_FACK != 0 && release {
                            crate::kern::global_free(g);
                        }
                    }
                    hi as u32
                }
            };
            crate::user2::PackDDElParam(m, lo as u32, h)
        }
        WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE => {
            let g = if msg & FLAG_GAVE_LO != 0 && lo != 0 { take_given(lo) } else { 0 };
            if g != 0 {
                let fl = block_flags(g);
                if m != WM_DDE_ADVISE {
                    set_block_flags(g, fl | F_RELEASE);
                }
                if m != WM_DDE_DATA || fl & F_ACKREQ != 0 {
                    p.in_copy.push((mp1, hi, g));
                }
            }
            crate::user2::PackDDElParam(m, g, hi as u32)
        }
        WM_DDE_EXECUTE => {
            let g = if msg & FLAG_GAVE_HI != 0 && hi != 0 { take_given(hi) } else { 0 };
            if g != 0 {
                p.in_exec.push((mp1, g, hi));
            }
            g
        }
        _ => mp2,
    };
    let r = (m as u16, wp, lp);
    if p.seen.len() >= 16 {
        p.seen.remove(0);
    }
    p.seen.push((key, r));
    r
}

/// SendMessage(HWND_BROADCAST, WM_DDE_INITIATE...) to the other
/// processes' top-level windows (Win32 programs' and Windows tasks').
pub fn broadcast(m: u32, wp: u32, lp: u32) {
    let me = this_pid();
    let from = pm_of(wp);
    let mut to = Vec::new();
    let e = unsafe { WinBeginEnumWindows(HWND_DESKTOP) };
    loop {
        let f = unsafe { WinGetNextWindow(e) };
        if f == 0 {
            break;
        }
        let c = if is_peer(f) { f } else { unsafe { WinWindowFromID(f, FID_CLIENT) } };
        if c != 0 && is_peer(c) && window_pid(c) != me {
            to.push(c);
        }
    }
    unsafe { WinEndEnumWindows(e) };
    for c in to {
        unsafe { WinSendMsg(c, W16X | FLAG_HWND | (m & 0xffff), from, lp) };
    }
}
