//! The Windows DDEMLs (WIN16's and W32USER's) and this one, to each other:
//! registrations and monitors.
//!
//! Windows programs' DDEML instances list themselves in a named shared
//! block (`\SHAREMEM\WIN16\DDEML`: each instance window's PM window and
//! afCmd) and tell each other with posted messages `W16X | 0x3EE`
//! (XTYP_REGISTER / XTYP_UNREGISTER: wParam 1 or 0, lParam a giveable
//! block with the service's atom and the instance-specific name's) and
//! `W16X | 0x3EF` (a monitor's event: wParam the MF_ flag >> 24, lParam a
//! giveable block with the MON*STRUCT in WIN16's 16-bit form, string
//! handles as system atoms the monitor holds, then a trailer: the
//! sender's process, the held atoms' mask (a message: the PM window of
//! hwndTo) and the PM window of wParam).
//!
//! PMDDEML's instances join that list (their agents, afCmd with
//! `PM_INSTANCE`), so a Windows program's registrations and events reach
//! them as those messages, which are made XTYP_REGISTER and IBM's
//! MON*STRUCTs here; and PMDDEML's own registrations and events go to the
//! Windows instances the same way (PM's monitors have them as
//! AM_MONITOR already, mon.rs).

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::conv::dispatch;
use crate::handles::*;
use crate::mon::*;
use crate::mon::{release_hooks, set_hooks};
use crate::pm::*;

/// The Windows messages' tag (WIN16's W16X).
const W16X: u32 = 0x0020_0000;
pub const WM_REGISTER: u32 = W16X | 0x3ee;
pub const WM_MONITOR: u32 = W16X | 0x3ef;
/// afCmd's mark of a PMDDEML instance in the list (no Windows flag).
const PM_INSTANCE: u32 = 0x8000_0000;
const APPCLASS_MASK: u32 = 0xf;
const CBF_SKIP_REGISTRATIONS: u32 = 0x0008_0000;
const CBF_SKIP_UNREGISTRATIONS: u32 = 0x0010_0000;

const REG_NAME: &[u8] = b"\\SHAREMEM\\WIN16\\DDEML\0";
const REG_SLOTS: usize = 64;

struct Registry {
    slots: [[u32; 2]; REG_SLOTS],
}

fn registry() -> Option<&'static mut Registry> {
    static mut P: *mut Registry = null_mut();
    unsafe {
        if P.is_null() {
            let mut p: *mut u8 = null_mut();
            let rw = os2::PAG_READ | os2::PAG_WRITE;
            let size = core::mem::size_of::<Registry>() as u32;
            if os2::DosGetNamedSharedMem(&mut p, REG_NAME.as_ptr(), rw) != 0
                && os2::DosAllocSharedMem(&mut p, REG_NAME.as_ptr(), size, rw | os2::PAG_COMMIT) != 0
                && os2::DosGetNamedSharedMem(&mut p, REG_NAME.as_ptr(), rw) != 0
            {
                return None;
            }
            P = p as *mut Registry;
        }
        P.as_mut()
    }
}

fn alive(h: u32) -> bool {
    h != 0 && unsafe { WinIsWindow(0, h) } != 0
}

/// An instance (its agent) enters the list, or its afCmd changes.
pub fn enter(agent: u32, flags: u32) {
    let Some(r) = registry() else { return };
    let slot = r.slots.iter().position(|s| s[0] == agent).or_else(|| r.slots.iter().position(|s| !alive(s[0])));
    if let Some(k) = slot {
        r.slots[k] = [agent, flags | PM_INSTANCE];
    }
}

pub fn leave(agent: u32) {
    if let Some(r) = registry() {
        for s in r.slots.iter_mut().filter(|s| s[0] == agent) {
            *s = [0, 0];
        }
    }
}

/// The Windows instances (not PMDDEML's): PM windows, afCmd.
fn windows_instances() -> Vec<(u32, u32)> {
    let Some(r) = registry() else { return Vec::new() };
    r.slots.iter().filter(|s| s[1] & PM_INSTANCE == 0 && alive(s[0])).map(|s| (s[0], s[1])).collect()
}

fn is_monitor(fl: u32) -> bool {
    fl & APPCLASS_MASK == crate::APPCLASS_MONITOR
}

/// Does a Windows monitor want `mf`?
pub fn monitoring(mf: u32) -> bool {
    let Some(r) = registry() else { return false };
    r.slots.iter().any(|s| s[0] != 0 && s[1] & PM_INSTANCE == 0 && is_monitor(s[1]) && s[1] & mf != 0 && alive(s[0]))
}

fn window_pid(h: u32) -> u32 {
    let (mut p, mut t) = (0, 0);
    unsafe { WinQueryWindowProcess(h, &mut p, &mut t) };
    p
}

/// Post one of the Windows DDEMLs' messages with `bytes` in a giveable
/// block the receiver frees.
fn give_post(to: u32, msg: u32, wp: u32, bytes: &[u8]) -> bool {
    let mut p: *mut u8 = null_mut();
    let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE;
    if unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), bytes.len().max(1) as u32, fl) } != 0 {
        return false;
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    let (me, them) = (crate::my_pid(), window_pid(to));
    if them != me && unsafe { DosGiveSharedMem(p, them, os2::PAG_READ | os2::PAG_WRITE) } != 0 {
        unsafe { os2::DosFreeMem(p) };
        return false;
    }
    let ok = unsafe { WinPostMsg(to, msg, wp, p as u32) } != 0;
    if them != me || !ok {
        unsafe { os2::DosFreeMem(p) };
    }
    ok
}

fn atom_name(a: u32) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a, b.as_mut_ptr(), 256) } as usize;
    b[..n.min(255)].to_vec()
}

fn add_atom(name: &[u8]) -> u32 {
    if name.is_empty() {
        return 0;
    }
    let mut z = name.to_vec();
    z.push(0);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) }
}

fn delete_atom(a: u32) {
    if a >= 0xc000 {
        unsafe { WinDeleteAtom(WinQuerySystemAtomTable(), a) };
    }
}

/// A string handle's atom (a reference of its own; 0 for none).
fn atom_of(h: u32) -> u32 {
    string(h).map_or(0, |(s, _, _)| add_atom(&s))
}

// ---- Registrations ----

/// DdeNameService's XTYP_REGISTER (UNREGISTER) to the Windows instances
/// (the receiver deletes the atoms): the service and
/// "NAME(0xHHHHHHHH)" with our agent.
pub fn register(agent: u32, svc: u32, on: bool) {
    let Some((name, _, _)) = string(svc) else { return };
    let skip = if on { CBF_SKIP_REGISTRATIONS } else { CBF_SKIP_UNREGISTRATIONS };
    let mut spec = name.clone();
    spec.extend_from_slice(alloc::format!("(0x{agent:08x})").as_bytes());
    for (pm, fl) in windows_instances() {
        if is_monitor(fl) || fl & skip != 0 {
            continue;
        }
        let (a, s) = (add_atom(&name) as u16, add_atom(&spec) as u16);
        let b = [a.to_le_bytes(), s.to_le_bytes()].concat();
        if !give_post(pm, WM_REGISTER, on as u32, &b) {
            delete_atom(a as u32);
            delete_atom(s as u32);
        }
    }
}

/// A Windows instance's XTYP_REGISTER (UNREGISTER) at our agent.
pub fn registered(h: u32, on: bool, p: *mut u8) -> u32 {
    if p.is_null() {
        return 0;
    }
    let (a, s) = unsafe { ((p as *const u16).read_unaligned() as u32, (p as *const u16).add(1).read_unaligned() as u32) };
    unsafe { os2::DosFreeMem(p) };
    let skip = if on { CBF_SKIP_REGISTRATIONS } else { CBF_SKIP_UNREGISTRATIONS };
    if let Some(i) = crate::instance(h)
        && !is_monitor(i.flags)
        && i.flags & skip == 0
    {
        let (svc, spec) = (string_handle(&atom_name(a), 0, 0), string_handle(&atom_name(s), 0, 0));
        dispatch(h, if on { crate::XTYP_REGISTER } else { crate::XTYP_UNREGISTER }, 0, 0, svc, spec, 0, 0, 0);
        free_string(svc);
        free_string(spec);
    }
    delete_atom(a);
    delete_atom(s);
    0
}

// ---- Monitors ----

/// PM's DDE messages and Windows' (in a MONMSGSTRUCT).
const PM_TO_WIN: [(u32, u16); 10] = [
    (0xa0, 0x3e0),
    (0xa1, 0x3e6),
    (0xa2, 0x3e4),
    (0xa3, 0x3e5),
    (0xa4, 0x3e2),
    (0xa5, 0x3e3),
    (0xa6, 0x3e7),
    (0xa7, 0x3e8),
    (0xa8, 0x3e1),
    // WM_DDE_INITIATEACK: Windows answers WM_DDE_INITIATE with an ACK.
    (0xa9, 0x3e4),
];

/// Where the (held) string atoms of each 16-bit MON*STRUCT are.
fn hsz_fields(mf: u32) -> &'static [usize] {
    match mf {
        MF_CALLBACKS => &[22, 26],
        MF_CONV => &[10, 14],
        MF_LINKS => &[12, 16, 20],
        _ => &[],
    }
}

fn rd16(b: &[u8], at: usize) -> u32 {
    if at + 2 <= b.len() { u16::from_le_bytes([b[at], b[at + 1]]) as u32 } else { 0 }
}

fn rd32(b: &[u8], at: usize) -> u32 {
    if at + 4 <= b.len() { u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) } else { 0 }
}

/// A 16-bit MON*STRUCT being made.
struct M(Vec<u8>);

impl M {
    fn w(mut self, v: u32) -> M {
        self.0.extend_from_slice(&(v as u16).to_le_bytes());
        self
    }
    fn l(mut self, v: u32) -> M {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
}

/// One of our events (IBM's MON*STRUCT, mon.rs) for the Windows monitors
/// that asked for it: WIN16's form, our strings as atoms they hold.
pub fn forward(mf: u32, ibm: &[u8]) {
    if !monitoring(mf) {
        return;
    }
    let l = |at| rd32(ibm, at);
    let w = |at| rd16(ibm, at);
    // Our string handles' atoms (let go once sent).
    let mut atoms = Vec::new();
    let mut s = |h: u32| {
        let a = atom_of(h);
        if a != 0 {
            atoms.push(a);
        }
        a
    };
    let task = l(12) >> 16;
    let (m, pms) = match mf {
        MF_HSZ_INFO => {
            let mut m = M(alloc::vec![0, 0]).w(w(4)).l(l(6)).l(l(10)).w(0).w(0);
            let name = string(l(10)).map(|x| x.0).unwrap_or_default();
            m.0.extend_from_slice(&name);
            m.0.push(0);
            (m, None)
        }
        MF_ERRORS => (M(alloc::vec![0, 0]).w(l(4)).l(l(8)).w(0), None),
        MF_CONV => (M(alloc::vec![0, 0]).w(l(4)).l(l(8)).w(0).l(s(l(16))).l(s(l(20))).l(l(24)).l(l(28)), None),
        MF_LINKS => (
            M(alloc::vec![0, 0]).l(l(4)).w(0).w(l(32)).w(l(36)).l(s(l(12))).l(s(l(16))).l(s(l(20))).w(w(40)).w(w(42)).l(l(28)).l(l(24)),
            None,
        ),
        MF_CALLBACKS => (
            M(alloc::vec![0, 0]).w(0).l(l(4)).w(0).l(l(12)).w(w(16)).w(w(18)).l(l(20)).l(s(l(24))).l(s(l(28))).l(l(32)).l(l(36)).l(l(40)),
            None,
        ),
        MF_SENDMSGS | MF_POSTMSGS => {
            let pmsg = l(16);
            let msg = PM_TO_WIN.iter().find(|x| x.0 == pmsg).map_or(0, |x| x.1 as u32);
            if msg == 0 {
                return;
            }
            // lParam as Windows has it: atoms of the DDEINIT's application
            // and topic, or of the DDESTRUCT's item (with its format, or
            // an ACK's status).
            let s1 = cstr_at(ibm, w(32) as usize);
            let s2 = cstr_at(ibm, w(34) as usize);
            let (lo, hi) = if pmsg == 0xa0 || pmsg == 0xa9 {
                (add_atom(&s1), add_atom(&s2))
            } else {
                let st = w(28);
                let lo = match pmsg {
                    0xa1 | 0xa5 => w(30),
                    0xa2 => (if st & 1 != 0 { 0x8000 } else { 0 }) | (if st & 2 != 0 { 0x4000 } else { 0 }) | (st >> 8) & 0xff,
                    _ => 0,
                };
                (lo, add_atom(&s1))
            };
            for a in [lo, hi] {
                if a >= 0xc000 && (pmsg == 0xa0 || pmsg == 0xa9 || a == hi) {
                    atoms.push(a);
                }
            }
            (M(alloc::vec![0, 0]).w(0).l(l(8)).w(0).w(msg).w(0).l(lo & 0xffff | hi << 16), Some((l(4), l(20))))
        }
        _ => return,
    };
    // Which of lParam's words are atoms (a message's).
    let lp_words: u32 = match (pms.is_some(), l(16)) {
        (false, _) => 0,
        (true, 0xa0 | 0xa9) => 3,
        (true, _) => 2,
    };
    let _ = task;
    let mut b = m.0;
    let cb = b.len();
    b[0..2].copy_from_slice(&(cb as u16).to_le_bytes());
    let (to, wp) = pms.unwrap_or((0, 0));
    b.extend_from_slice(&crate::my_pid().to_le_bytes());
    b.extend_from_slice(&to.to_le_bytes());
    b.extend_from_slice(&wp.to_le_bytes());
    if pms.is_some() {
        b.extend_from_slice(&0u32.to_le_bytes());
    }
    let fields = hsz_fields(mf);
    for (pm, fl) in windows_instances() {
        if !is_monitor(fl) || fl & mf == 0 {
            continue;
        }
        let mut held = 0u32;
        for (k, &at) in fields.iter().enumerate() {
            let a = rd16(&b, at);
            if a >= 0xc000 && add_atom(&atom_name(a)) != 0 {
                held |= 1 << k;
            }
        }
        if !fields.is_empty() {
            b[cb + 4..cb + 8].copy_from_slice(&held.to_le_bytes());
        }
        let mut lp_held = 0u32;
        for k in 0..2 {
            let a = rd16(&b, 14 + 2 * k);
            if lp_words & 1 << k != 0 && a >= 0xc000 && add_atom(&atom_name(a)) != 0 {
                lp_held |= 1 << k;
            }
        }
        if pms.is_some() {
            b[cb + 12..cb + 16].copy_from_slice(&lp_held.to_le_bytes());
        }
        if !give_post(pm, WM_MONITOR, mf >> 24, &b) {
            for (k, &at) in fields.iter().enumerate() {
                if held & 1 << k != 0 {
                    delete_atom(rd16(&b, at));
                }
            }
            for k in 0..2 {
                if lp_held & 1 << k != 0 {
                    delete_atom(rd16(&b, 14 + 2 * k));
                }
            }
        }
    }
    for a in atoms {
        delete_atom(a);
    }
}

/// A Windows program's event at our monitor's agent: IBM's MON*STRUCT,
/// XTYP_MONITOR (its strings our handles for the callback).
pub fn event(h: u32, mf: u32, p: *mut u8) -> u32 {
    if p.is_null() {
        return 0;
    }
    let cb = unsafe { (p as *const u16).read_unaligned() } as usize;
    let b = unsafe { core::slice::from_raw_parts(p, cb.max(2)) }.to_vec();
    let tail = |i: usize| unsafe { (p.add(cb + 4 * i) as *const u32).read_unaligned() };
    let message = (mf << 24) & (MF_SENDMSGS | MF_POSTMSGS) != 0;
    let (from, to, wpm, lp_held) = (tail(0), tail(1), tail(2), if message { tail(3) } else { 0 });
    unsafe { os2::DosFreeMem(p) };
    let mf = mf << 24;
    let fields = hsz_fields(mf);
    let held = if fields.is_empty() { 0 } else { to };
    let l = |at| rd32(&b, at);
    let w = |at| rd16(&b, at);
    let mut made = Vec::new();
    let mut s = |at: usize| {
        let n = atom_name(w(at));
        if n.is_empty() {
            return 0;
        }
        let x = string_handle(&n, 0, 0);
        made.push(x);
        x
    };
    // IBM's hTask: the process in the high word.
    let task = from << 16;
    let mut o = W32::new();
    match mf {
        MF_HSZ_INFO => {
            o = o.u32(0x17).u16(w(2) as u16).u32(l(4)).u32(l(8)).u32(task).u32(0);
            let n = b.get(16..).map(|x| x.iter().take_while(|&&c| c != 0).copied().collect::<Vec<u8>>()).unwrap_or_default();
            o.0.extend_from_slice(&n);
            o.0.push(0);
            o.0.resize(0x117, 0);
        }
        MF_ERRORS => o = o.u32(0x10).u32(w(2)).u32(l(4)).u32(task),
        MF_CONV => o = o.u32(0x20).u32(w(2)).u32(l(4)).u32(task).u32(s(10)).u32(s(14)).u32(l(18)).u32(l(22)),
        MF_LINKS => o = o.u32(0x2c).u32(l(2)).u32(task).u32(s(12)).u32(s(16)).u32(s(20)).u32(l(32)).u32(l(28)).u32(w(8)).u32(w(10)).u16(w(24) as u16).u16(w(26) as u16),
        MF_CALLBACKS => {
            o = o.u32(0x68).u32(l(4)).u32(task).u32(l(10)).u16(w(14) as u16).u16(w(16) as u16).u32(l(18)).u32(s(22)).u32(s(26)).u32(l(30)).u32(l(34)).u32(l(38));
            o.0.resize(0x68, 0);
        }
        MF_SENDMSGS | MF_POSTMSGS => {
            let wmsg = w(10);
            let msg = PM_TO_WIN.iter().find(|x| x.1 as u32 == wmsg).map_or(wmsg, |x| x.0);
            // lParam's atoms (held for us) as IBM's strings: a
            // DDEINIT's application and topic, a DDESTRUCT's item; its
            // format or an ACK's status.
            let lp = l(14);
            let name = |k: u32| if lp_held & 1 << k != 0 { atom_name(lp >> (16 * k) & 0xffff) } else { Vec::new() };
            let init = wmsg == 0x3e0 || (wmsg == 0x3e4 && mf == MF_SENDMSGS);
            let (s1, s2) = if init { (name(0), name(1)) } else { (name(1), Vec::new()) };
            let (st, fmt) = match wmsg {
                0x3e4 if !init => ((lp & 0x8000 != 0) as u32 | if lp & 0x4000 != 0 { 2 } else { 0 } | (lp & 0xff) << 8, 0),
                0x3e6 | 0x3e3 => (0, lp & 0xffff),
                _ => (0, 0),
            };
            let o1 = if s1.is_empty() && s2.is_empty() { 0 } else { 0x48 };
            let o2 = if s2.is_empty() { 0 } else { 0x48 + s1.len() as u16 + 1 };
            o = o.u32(0x48).u32(if to == 0xffff { 0 } else { to }).u32(l(4)).u32(task).u32(msg).u32(wpm).u32(lp).u16(st as u16).u16(fmt as u16).u16(o1).u16(o2).u32(0);
            o.0.resize(0x48, 0);
            if o1 != 0 {
                o.0.extend_from_slice(&s1);
                o.0.push(0);
            }
            if o2 != 0 {
                o.0.extend_from_slice(&s2);
                o.0.push(0);
            }
        }
        _ => {}
    }
    if !o.0.is_empty()
        && let Some(i) = crate::instance(h)
        && is_monitor(i.flags)
        && i.flags & mf != 0
    {
        let st = make_struct(0, o.0.as_ptr(), o.0.len() as u32, o.0.len() as u32, 0, 0);
        let hd = data_handle(st, 0);
        dispatch(h, XTYP_MONITOR, 0, 0, 0, 0, hd, 0, mf);
        free_data(hd);
    }
    for x in made {
        free_string(x);
    }
    for (k, &at) in fields.iter().enumerate() {
        if held & 1 << k != 0 {
            delete_atom(w(at));
        }
    }
    for k in 0..2 {
        if lp_held & 1 << k != 0 {
            delete_atom(w(14 + 2 * k));
        }
    }
    0
}

/// The NUL-terminated string at `o` (0: none).
fn cstr_at(b: &[u8], o: usize) -> Vec<u8> {
    if o == 0 || o >= b.len() {
        return Vec::new();
    }
    b[o..].iter().take_while(|&&c| c != 0).copied().collect()
}

struct W32(Vec<u8>);

impl W32 {
    fn new() -> W32 {
        W32(Vec::new())
    }
    fn u32(mut self, v: u32) -> W32 {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u16(mut self, v: u16) -> W32 {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
}

// ---- PM's DDE messages for the Windows monitors ----

/// Rs2DdeWinHooks(on): a Windows DDEML's monitor that wants messages
/// (MF_SENDMSGS, MF_POSTMSGS) has PMDDEML's system hooks set for it (and
/// released: `on` 0), as a monitor of ours sets them, so that every PM
/// process reports the PM DDE messages it sends and takes (mon.rs) to it
/// too: PM programs' plain DDE (WinDdeInitiate, WinDdePostMsg). An rs2
/// export (ordinal 200), not IBM's.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2DdeWinHooks(on: u32) -> u32 {
    if on != 0 { set_hooks() as u32 } else { release_hooks(); 1 }
}
