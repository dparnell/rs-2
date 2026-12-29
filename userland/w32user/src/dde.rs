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
//!
//! **PM programs' DDE servers** are bridged as WIN16 bridges them: the
//! broadcast also goes to PM's DDE (WinDdeInitiate with the atoms'
//! names). A PM server's WM_DDE_INITIATEACK (sent) becomes the client's
//! WM_DDE_ACK, its DDESTRUCTs (WM_DDE_DATA, ACK, TERMINATE) Windows'
//! messages with GlobalAlloc blocks, atoms and packed lParams; the
//! client's messages to it become DDESTRUCTs (WinDdePostMsg).
//!
//! **PM programs' DDE clients** reach Win32 servers the other way round:
//! PM's WM_DDE_INITIATE (WinDdeInitiate sends it to every top-level
//! window, a frame passes it to its client) becomes Windows'
//! WM_DDE_INITIATE with atoms (one from a Win32 or Windows window is not
//! taken: those speak the messages themselves); the server's WM_DDE_ACK
//! in answer becomes WinDdeRespond; the client's DDESTRUCTs (REQUEST,
//! POKE, EXECUTE, ADVISE, UNADVISE, ACK, TERMINATE) become Windows'
//! messages, and the server's DATA, ACK and TERMINATE DDESTRUCTs.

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
    #[link_name = "PMWIN.718"]
    fn WinDdeInitiate(client: u32, app: *const u8, topic: *const u8, ctx: *const u32) -> u32;
    #[link_name = "PMWIN.719"]
    fn WinDdePostMsg(to: u32, from: u32, wm: u32, dde: *mut u8, fl: u32) -> u32;
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(t: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.721"]
    fn WinDeleteAtom(t: u32, a: u32) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(t: u32, a: u32, buf: *mut u8, cch: u32) -> u32;
    #[link_name = "PMWIN.720"]
    fn WinDdeRespond(client: u32, server: u32, app: *const u8, topic: *const u8, ctx: *const u32) -> u32;
}

// PM's DDE messages and DDESTRUCT status bits.
const PM_DDE_INITIATE: u32 = 0xa0;
const PM_DDE_REQUEST: u32 = 0xa1;
const PM_DDE_ACK: u32 = 0xa2;
const PM_DDE_DATA: u32 = 0xa3;
const PM_DDE_ADVISE: u32 = 0xa4;
const PM_DDE_UNADVISE: u32 = 0xa5;
const PM_DDE_POKE: u32 = 0xa6;
const PM_DDE_EXECUTE: u32 = 0xa7;
const PM_DDE_TERMINATE: u32 = 0xa8;
const PM_DDE_INITIATEACK: u32 = 0xa9;
const PM_FACK: u16 = 0x0001;
const PM_FBUSY: u16 = 0x0002;
const PM_FNODATA: u16 = 0x0004;
const PM_FACKREQ: u16 = 0x0008;
const PM_FRESPONSE: u16 = 0x0010;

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
    out: Vec<(u32, u16, usize, bool)>,
    /// Sent EXECUTE: (to, the selector given, our commands).
    out_exec: Vec<(u32, u16, usize)>,
    /// Received DATA, POKE or ADVISE: (from, item, our copy), freed on a
    /// negative ACK.
    in_copy: Vec<(u32, u16, usize)>,
    /// Received EXECUTE: (from, our copy, the selector given).
    in_exec: Vec<(u32, usize, u16)>,
    /// Messages to PM servers waiting for their ACK: (to, the block to
    /// free on a positive one, an execute's commands to give back).
    pm: Vec<(u32, usize, usize)>,
    /// What a PM client gave a Win32 server: (from, the item's atom (0
    /// for an execute), our block), freed when the server refuses it (an
    /// execute's when it answers).
    pm_in: Vec<(u32, u16, usize)>,
    /// Posted messages translated: (msg, mp1, mp2, time) and the result
    /// (PeekMessage looks at a message before GetMessage takes it).
    seen: Vec<((u32, u32, u32, u32), (u16, usize, usize))>,
}

static PENDING: Global<Option<Pending>> = Global::new(None);

fn pending() -> &'static mut Pending {
    PENDING.get().get_or_insert_with(Pending::default)
}

fn this_pid() -> u32 {
    crate::foreign::this_pid()
}

pub fn window_pid(pm: u32) -> u32 {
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
pub fn pm_of(h: u32) -> u32 {
    if let Some(p) = crate::foreign::pm(h) {
        return p;
    }
    crate::wnd::wnd(crate::wnd::hw(h)).map_or(0, |w| w.client)
}

/// The HWND for the PM window in mp1: our window's, else another
/// process's (tagged).
pub fn hwnd_for(pm: u32) -> u32 {
    let h = crate::wnd::hwnd_of(pm);
    if h != 0 { h as u32 } else { crate::foreign::TAG | pm }
}

fn sel_flat(sel: u16) -> *mut u8 {
    (((sel as u32) >> 3) << 16) as *mut u8
}

/// A copy of block `g` in giveable shared memory given to process `pid`:
/// its selector (0 if that failed).
fn give_copy(g: usize, pid: u32) -> u16 {
    let n = crate::kern::global_size(g);
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return 0;
    }
    let room = (n + SHARE_TAIL as usize).next_multiple_of(0x10000);
    let mut s: *mut u8 = core::ptr::null_mut();
    let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE | os2::OBJ_TILE;
    if unsafe { os2::DosAllocSharedMem(&mut s, core::ptr::null(), room as u32, fl) } != 0 {
        crate::kern::global_unlock(g);
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(p as *const u8, s, n as usize);
        let t = s.add((room - SHARE_TAIL as usize) as usize) as *mut u32;
        t.write_unaligned(SHARE_MAGIC);
        t.add(1).write_unaligned(n as u32);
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
fn take_given(sel: u16) -> usize {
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
    let g = crate::kern::global_alloc(GMEM_MOVEABLE_DDESHARE, n.max(1) as usize);
    let q = crate::kern::global_lock(g);
    if q != 0 {
        unsafe { core::ptr::copy_nonoverlapping(p, q as *mut u8, n as usize) };
        crate::kern::global_unlock(g);
    }
    unsafe { os2::DosFreeMem(p) };
    g
}

/// A block's first word (DDEDATA's, DDEPOKE's or DDEADVISE's flags).
pub fn block_flags(g: usize) -> u16 {
    let p = crate::kern::global_lock(g);
    if p == 0 || crate::kern::global_size(g) < 2 {
        return 0;
    }
    let f = unsafe { (p as *const u16).read_unaligned() };
    crate::kern::global_unlock(g);
    f
}

fn set_block_flags(g: usize, f: u16) {
    let p = crate::kern::global_lock(g);
    if p != 0 && crate::kern::global_size(g) >= 2 {
        unsafe { (p as *mut u16).write_unaligned(f) };
    }
    crate::kern::global_unlock(g);
}

/// SendMessage of a DDE message to another process's window `to` (PM's
/// client window): WM_DDE_INITIATE, the ACK that answers it.
pub fn send(to: u32, m: u32, wp: usize, lp: usize) -> usize {
    if !is_peer(to) {
        if m & 0xffff == WM_DDE_ACK {
            // A server's answer to a PM client's WM_DDE_INITIATE.
            let (a, t) = (lp as u16, (lp >> 16) as u16);
            let (app, topic) = (crate::z(&atom_name(a)), crate::z(&atom_name(t)));
            delete_atom(a);
            delete_atom(t);
            return unsafe { (WinDdeRespond(to, pm_of(wp as u32), app.as_ptr(), topic.as_ptr(), core::ptr::null())) as usize };
        }
        return to_pm(to, m, wp, lp) as usize;
    }
    unsafe { (WinSendMsg(to, W16X | FLAG_HWND | (m & 0xffff), pm_of(wp as u32), lp as u32)) as usize }
}

/// PostMessage of a DDE message to another process's window `to`.
pub fn post(to: u32, m: u32, wp: usize, lp: usize) -> bool {
    let m = m & 0xffff;
    if !is_peer(to) {
        return to_pm(to, m, wp, lp);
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
            s as u32 | ((item & 0xffff) << 16) as u32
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
            let hi16 = match p.in_exec.iter().position(|e| e.0 == to && e.1 == (hi as u32) as usize && hi != 0) {
                Some(i) => {
                    let (_, copy, sel) = p.in_exec.remove(i);
                    crate::kern::global_free(copy as usize);
                    sel
                }
                None => {
                    // A refused block: ours to free.
                    if let Some(i) = p.in_copy.iter().position(|e| e.0 == to && e.1 == hi as u16) {
                        let (_, _, copy) = p.in_copy.remove(i);
                        if st & DDE_FACK as usize == 0 {
                            crate::kern::global_free(copy as usize);
                        }
                    }
                    hi as u16
                }
            };
            ((st & 0xffff) | ((hi16 as u32) << 16) as usize) as u32
        }
        _ => lp as u32,
    };
    let ok = unsafe { WinPostMsg(to, msg, pm_of(wp as u32), mp2) } != 0;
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
pub fn incoming(msg: u32, mp1: u32, mp2: u32, posted: Option<u32>) -> (u16, usize, usize) {
    let m = msg & 0xffff;
    let wp = if msg & FLAG_HWND != 0 { crate::handle(hwnd_for(mp1)) } else { mp1 as usize };
    let Some(time) = posted else { return (m as u16, wp, mp2 as usize) };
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
                            crate::kern::global_free(g as usize);
                        }
                    }
                    (hi as u32) as usize
                }
            };
            crate::user2::PackDDElParam(m, lo as usize, h as usize)
        }
        WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE => {
            let g = if msg & FLAG_GAVE_LO != 0 && lo != 0 { take_given(lo) } else { 0 };
            if g != 0 {
                let fl = block_flags(g);
                if m != WM_DDE_ADVISE {
                    set_block_flags(g, fl | F_RELEASE);
                }
                if m != WM_DDE_DATA || fl & F_ACKREQ != 0 {
                    p.in_copy.push((mp1, hi, (g as u32) as usize));
                }
            }
            crate::user2::PackDDElParam(m, g, hi as usize)
        }
        WM_DDE_EXECUTE => {
            let g = if msg & FLAG_GAVE_HI != 0 && hi != 0 { take_given(hi) } else { 0 };
            if g != 0 {
                p.in_exec.push((mp1, (g as u32) as usize, hi));
            }
            g
        }
        _ => mp2 as usize,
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
pub fn broadcast(m: u32, wp: usize, lp: usize) {
    let me = this_pid();
    let from = pm_of(wp as u32);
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
        unsafe { WinSendMsg(c, W16X | FLAG_HWND | (m & 0xffff), from, lp as u32) };
    }
    // PM programs' servers.
    if from != 0 {
        let (a, t) = (crate::z(&atom_name(lp as u16)), crate::z(&atom_name((lp >> 16) as u16)));
        unsafe { WinDdeInitiate(from, a.as_ptr(), t.as_ptr(), core::ptr::null()) };
    }
}

// ---- PM programs' DDE ----

fn atom_name(a: u16) -> Vec<u8> {
    if a == 0 {
        return Vec::new();
    }
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a as u32, b.as_mut_ptr(), b.len() as u32) } as usize;
    b[..n.min(255)].to_vec()
}

fn add_atom(name: &[u8]) -> u16 {
    if name.is_empty() {
        return 0;
    }
    let z = crate::z(name);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) as u16 }
}

fn delete_atom(a: u16) {
    if a >= 0xc000 {
        unsafe { WinDeleteAtom(WinQuerySystemAtomTable(), a as u32) };
    }
}

fn block_bytes(g: usize) -> Vec<u8> {
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return Vec::new();
    }
    let v = unsafe { core::slice::from_raw_parts(p as *const u8, crate::kern::global_size(g) as usize) }.to_vec();
    crate::kern::global_unlock(g);
    v
}

/// A DDESTRUCT (cbData, fsStatus, usFormat, offszItemName, offabData,
/// the item's name and the data) in giveable shared memory.
fn ddestruct(status: u16, fmt: u16, item: &[u8], data: &[u8]) -> *mut u8 {
    let size = 12 + item.len() + 1 + data.len();
    let mut p: *mut u8 = core::ptr::null_mut();
    if unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), size as u32, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE) } != 0 {
        return core::ptr::null_mut();
    }
    unsafe {
        (p as *mut u32).write_unaligned(data.len() as u32);
        (p.add(4) as *mut u16).write_unaligned(status);
        (p.add(6) as *mut u16).write_unaligned(fmt);
        (p.add(8) as *mut u16).write_unaligned(12);
        (p.add(10) as *mut u16).write_unaligned((13 + item.len()) as u16);
        core::ptr::copy_nonoverlapping(item.as_ptr(), p.add(12), item.len());
        *p.add(12 + item.len()) = 0;
        core::ptr::copy_nonoverlapping(data.as_ptr(), p.add(13 + item.len()), data.len());
    }
    p
}

/// A DDESTRUCT's status, format, item and data.
fn dde_parts(p: *const u8) -> (u16, u16, Vec<u8>, Vec<u8>) {
    if p.is_null() {
        return (0, 0, Vec::new(), Vec::new());
    }
    unsafe {
        let cb = (p as *const u32).read_unaligned() as usize;
        let (st, fmt) = ((p.add(4) as *const u16).read_unaligned(), (p.add(6) as *const u16).read_unaligned());
        let (oi, od) = ((p.add(8) as *const u16).read_unaligned() as usize, (p.add(10) as *const u16).read_unaligned() as usize);
        (st, fmt, crate::cstr(p.add(oi)).to_vec(), core::slice::from_raw_parts(p.add(od), cb).to_vec())
    }
}

/// A Win32 client's message to a PM program's DDE window `to`: its
/// DDESTRUCT (the atoms and blocks it named let go as the server would).
fn to_pm(to: u32, m: u32, wp: usize, lp: usize) -> bool {
    let from = pm_of(wp as u32);
    let post = |wm: u32, d: *mut u8| unsafe { WinDdePostMsg(to, from, wm, d, 0) } != 0;
    match m {
        WM_DDE_REQUEST | WM_DDE_UNADVISE => {
            let (fmt, a) = (lp as u16, (lp >> 16) as u16);
            let wm = if m == WM_DDE_REQUEST { PM_DDE_REQUEST } else { PM_DDE_UNADVISE };
            let ok = post(wm, ddestruct(0, fmt, &atom_name(a), &[]));
            delete_atom(a);
            ok
        }
        WM_DDE_ADVISE | WM_DDE_POKE => {
            // DDEADVISE or DDEPOKE: flags, format (and the data).
            let (g, a) = crate::user2::unpack_dde(m, lp);
            let b = block_bytes(g);
            if b.len() < 4 {
                return false;
            }
            let (fl, fmt) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
            let (wm, st, data) = if m == WM_DDE_ADVISE {
                (PM_DDE_ADVISE, if fl & F_DEFERUPD != 0 { PM_FNODATA } else { 0 } | if fl & F_ACKREQ != 0 { PM_FACKREQ } else { 0 }, &b[..0])
            } else {
                (PM_DDE_POKE, 0, &b[4..])
            };
            // Freed when the server takes it (a poke's only with fRelease).
            let free = m == WM_DDE_ADVISE || fl & F_RELEASE != 0;
            pending().pm.push((to, if free { (g as u32) as usize } else { 0 }, 0));
            let ok = post(wm, ddestruct(st, fmt, &atom_name(a as u16), data));
            if ok {
                delete_atom(a as u16);
                crate::user2::FreeDDElParam(m, lp);
            } else {
                pending().pm.pop();
            }
            ok
        }
        WM_DDE_EXECUTE => {
            let b = block_bytes(lp);
            let n = b.iter().position(|&c| c == 0).map_or(b.len(), |i| i + 1);
            pending().pm.push((to, 0, (lp as u32) as usize));
            let ok = post(PM_DDE_EXECUTE, ddestruct(0, 1, b"", &b[..n]));
            if !ok {
                pending().pm.pop();
            }
            ok
        }
        WM_DDE_ACK => {
            // A client acknowledges data, a server a client's message.
            let (lo, a) = crate::user2::unpack_dde(m, lp);
            let lo = lo as u16;
            let st = if lo & 0x8000 != 0 { PM_FACK } else { 0 } | if lo & 0x4000 != 0 { PM_FBUSY } else { 0 } | (lo & 0xff) << 8;
            let pin = &mut pending().pm_in;
            // An execute's commands (ours): let go. A refused block: ours.
            let (item, atom) = match pin.iter().position(|e| e.0 == to && e.1 == 0 && e.2 == (a as u32) as usize) {
                Some(i) => {
                    crate::kern::global_free(pin.remove(i).2 as usize);
                    (Vec::new(), 0)
                }
                None => {
                    if let Some(i) = pin.iter().position(|e| e.0 == to && e.1 == a as u16 && a != 0) {
                        let (_, _, g) = pin.remove(i);
                        if lo & 0x8000 == 0 {
                            crate::kern::global_free(g as usize);
                        }
                    }
                    (atom_name(a as u16), a as u16)
                }
            };
            let ok = post(PM_DDE_ACK, ddestruct(st, 0, &item, &[]));
            if ok {
                delete_atom(atom);
                crate::user2::FreeDDElParam(m, lp);
            }
            ok
        }
        WM_DDE_DATA => {
            // A server's data (DDEDATA: flags, format, the data; none for
            // a deferred advise).
            let (g, a) = crate::user2::unpack_dde(m, lp);
            let b = if g != 0 { block_bytes(g) } else { Vec::new() };
            let (fl, fmt) = if b.len() >= 4 { (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]])) } else { (0, 0) };
            let st = if fl & F_RESPONSE != 0 { PM_FRESPONSE } else { 0 } | if fl & F_ACKREQ != 0 { PM_FACKREQ } else { 0 } | if g == 0 { PM_FNODATA } else { 0 };
            let data = if b.len() >= 4 { &b[4..] } else { &b[..0] };
            // A released block goes once the client has it (with an ACK
            // asked for, once it takes it).
            let wait = g != 0 && fl & F_RELEASE != 0 && fl & F_ACKREQ != 0;
            if wait {
                pending().pm.push((to, (g as u32) as usize, 0));
            }
            let ok = post(PM_DDE_DATA, ddestruct(st, fmt, &atom_name(a as u16), data));
            if ok {
                if g != 0 && fl & F_RELEASE != 0 && !wait {
                    crate::kern::global_free(g);
                }
                delete_atom(a as u16);
                crate::user2::FreeDDElParam(m, lp);
            } else if wait {
                pending().pm.pop();
            }
            ok
        }
        WM_DDE_TERMINATE => post(PM_DDE_TERMINATE, core::ptr::null_mut()),
        _ => false,
    }
}

/// Is `m` one of PM's DDE messages a Win32 client gets from a server?
/// (Or a client's, for a server: REQUEST, ADVISE, UNADVISE, POKE,
/// EXECUTE.)
pub fn is_pm_dde(m: u32) -> bool {
    (PM_DDE_REQUEST..=PM_DDE_INITIATEACK).contains(&m)
}

/// The PM message range of those (PeekMessage with a range).
pub const PM_RANGES: [(u32, u32); 1] = [(PM_DDE_REQUEST, PM_DDE_INITIATEACK)];

/// PM's WM_DDE_INITIATE (sent) at our window `h` (PM window `pmh`):
/// Windows' (with atoms of the names, deleted when it returns) from a PM
/// program's client. One from a Win32 program or a Windows task is
/// theirs to send as Windows' (they do). Under WIN16 the host makes it
/// (its proxy of the client, its atoms).
pub fn pm_initiate(h: u16, pmh: u32, mp1: u32, mp2: u32) -> u32 {
    let p = mp2 as *const u32;
    let r = deliver_initiate(h, pmh, mp1, mp2);
    if !p.is_null() {
        unsafe { os2::DosFreeMem(p as *mut u8) };
    }
    r
}

fn deliver_initiate(h: u16, pmh: u32, mp1: u32, mp2: u32) -> u32 {
    let p = mp2 as *const u32;
    if p.is_null() {
        return 0;
    }
    let (m, wp, lp) = if crate::kern::host().is_some() {
        let q = crate::pm::QMsg { hwnd: pmh, msg: PM_DDE_INITIATE, mp1, mp2, ..Default::default() };
        match crate::kern::translate(h, &q) {
            Some(r) => r,
            None => return 0,
        }
    } else {
        if mp1 == 0 || is_peer(mp1) || window_pid(mp1) == this_pid() {
            return 0;
        }
        let (app, topic) = unsafe { (crate::cstr(p.add(1).read_unaligned() as *const u8).to_vec(), crate::cstr(p.add(2).read_unaligned() as *const u8).to_vec()) };
        (WM_DDE_INITIATE as u16, crate::handle(crate::foreign::TAG | mp1), (add_atom(&app) as u32 | (add_atom(&topic) as u32) << 16) as usize)
    };
    crate::wnd::deliver(h, m, wp, lp, false);
    delete_atom(lp as u16);
    delete_atom((lp >> 16) as u16);
    1
}

/// A PM client's DDESTRUCT block for a server: flags, format, data.
fn server_block(flags: u16, fmt: u16, data: &[u8], nul: bool) -> usize {
    let g = crate::kern::global_alloc(GMEM_MOVEABLE_DDESHARE | 0x40, (data.len() as u32 + 5) as usize);
    let q = crate::kern::global_lock(g);
    if q != 0 {
        unsafe {
            let mut o = q as *mut u8;
            if !nul {
                (o as *mut u16).write_unaligned(flags);
                (o as *mut u16).add(1).write_unaligned(fmt);
                o = o.add(4);
            }
            core::ptr::copy_nonoverlapping(data.as_ptr(), o, data.len());
        }
        crate::kern::global_unlock(g);
    }
    g
}

/// A PM server's DDE message as Windows' (message, wParam, lParam),
/// translated once (PeekMessage may look at it before GetMessage takes
/// it: its time tells it from another with the same parameters); its
/// DDEINIT or DDESTRUCT is let go.
pub fn from_pm(m: u32, mp1: u32, mp2: u32, time: u32) -> (u16, usize, usize) {
    let key = (m, mp1, mp2, time);
    let cache = mp2 != 0 && time != 0;
    if cache && let Some(r) = pending().seen.iter().find(|s| s.0 == key) {
        return r.1;
    }
    let server = crate::handle(hwnd_for(mp1));
    let p = mp2 as *mut u8;
    let r = match m {
        PM_DDE_INITIATEACK => {
            // DDEINIT: cb, pszAppName, pszTopic (answering WM_DDE_INITIATE:
            // not packed).
            let (app, topic) = if p.is_null() {
                (Vec::new(), Vec::new())
            } else {
                unsafe { (crate::cstr((p as *const u32).add(1).read_unaligned() as *const u8).to_vec(), crate::cstr((p as *const u32).add(2).read_unaligned() as *const u8).to_vec()) }
            };
            (WM_DDE_ACK as u16, server, ((add_atom(&topic) as u32) << 16 | add_atom(&app) as u32) as usize)
        }
        PM_DDE_DATA => {
            let (st, fmt, item, data) = dde_parts(p);
            // DDEDATA: fRelease (the client frees it), fResponse,
            // fAckReq; the format, the data.
            let fl = F_RELEASE | if st & PM_FRESPONSE != 0 { F_RESPONSE } else { 0 } | if st & PM_FACKREQ != 0 { F_ACKREQ } else { 0 };
            // Zeroed, a byte over: PM servers' text need not end in a NUL
            // (CF_TEXT's does).
            let g = crate::kern::global_alloc(GMEM_MOVEABLE_DDESHARE | 0x40, (data.len() as u32 + 5) as usize);
            let q = crate::kern::global_lock(g);
            if q != 0 {
                unsafe {
                    (q as *mut u16).write_unaligned(fl);
                    (q as *mut u16).add(1).write_unaligned(fmt);
                    core::ptr::copy_nonoverlapping(data.as_ptr(), (q as *mut u8).add(4), data.len());
                }
                crate::kern::global_unlock(g);
            }
            (WM_DDE_DATA as u16, server, crate::user2::PackDDElParam(WM_DDE_DATA, g, add_atom(&item) as usize))
        }
        PM_DDE_ACK => {
            let (st, _, item, _) = dde_parts(p);
            let w = if st & PM_FACK != 0 { 0x8000 } else { 0 } | if st & PM_FBUSY != 0 { 0x4000 } else { 0 } | (st >> 8) as u32;
            // What the acknowledged message left: its block, an execute's
            // commands (the ACK's high word).
            let mut hi = 0;
            let pend = &mut pending().pm;
            if let Some(i) = pend.iter().position(|x| x.0 == mp1) {
                let (_, free, exec) = pend.remove(i);
                if free != 0 && st & PM_FACK != 0 {
                    crate::kern::global_free(free as usize);
                }
                hi = exec;
            }
            if hi == 0 {
                hi = (add_atom(&item) as u32) as usize;
            }
            (WM_DDE_ACK as u16, server, crate::user2::PackDDElParam(WM_DDE_ACK, w as usize, hi as usize))
        }
        PM_DDE_REQUEST | PM_DDE_UNADVISE => {
            let (_, fmt, item, _) = dde_parts(p);
            let m = if m == PM_DDE_REQUEST { WM_DDE_REQUEST } else { WM_DDE_UNADVISE };
            (m as u16, server, (fmt as u32 | (add_atom(&item) as u32) << 16) as usize)
        }
        PM_DDE_POKE | PM_DDE_ADVISE => {
            let (st, fmt, item, data) = dde_parts(p);
            let a = add_atom(&item);
            let (wm, g) = if m == PM_DDE_POKE {
                // fRelease: the server frees it (we do if it refuses it).
                (WM_DDE_POKE, server_block(F_RELEASE, fmt, &data, false))
            } else {
                let fl = if st & PM_FNODATA != 0 { F_DEFERUPD } else { 0 } | if st & PM_FACKREQ != 0 { F_ACKREQ } else { 0 };
                (WM_DDE_ADVISE, server_block(fl, fmt, &[], false))
            };
            pending().pm_in.push((mp1, a, (g as u32) as usize));
            (wm as u16, server, crate::user2::PackDDElParam(wm, g, a as usize))
        }
        PM_DDE_EXECUTE => {
            let (_, _, _, data) = dde_parts(p);
            let g = server_block(0, 0, &data, true);
            pending().pm_in.push((mp1, 0, (g as u32) as usize));
            (WM_DDE_EXECUTE as u16, server, g)
        }
        _ => (WM_DDE_TERMINATE as u16, server, 0),
    };
    // The block stays until the next one is translated: the message is
    // still to be removed from the queue, and PMDDEML's input hook (a
    // monitor's) reads it then. (Kept, its address is not the next
    // block's either, whose key would be this one's in the same tick.)
    static KEPT: Global<usize> = Global::new(0);
    if !p.is_null() {
        let old = core::mem::replace(KEPT.get(), p as usize);
        if old != 0 && old != p as usize {
            unsafe { os2::DosFreeMem(old as *mut u8) };
        }
    }
    if cache {
        let seen = &mut pending().seen;
        if seen.len() >= 16 {
            seen.remove(0);
        }
        seen.push((key, r));
    }
    r
}
