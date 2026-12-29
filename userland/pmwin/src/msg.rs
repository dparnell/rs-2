//! Message queues, sending and posting, the message loop and timers.
//!
//! Every thread with a message queue has a shared event semaphore; posting
//! to a queue (or invalidating one of its windows) wakes it when the PM
//! lock is released. A message sent to a window of another thread goes
//! into that thread's queue of sent messages and the sender waits for the
//! reply, answering messages sent to itself meanwhile. Window procedures
//! of applications run without the PM lock. The PM server never waits for
//! an application: what it sends is processed later, like a posted
//! message, and its result is dropped.

#![allow(non_snake_case)]

use core::sync::atomic::{AtomicU32, Ordering};

use pmwin::HWND_DESKTOP;

use crate::ctl;
use crate::gpiapi::PointL;
use crate::state::{self, now, pid, st, QMsg, Queue, Sent, WndProc};
use crate::win::*;
use crate::{accel, hooks, lock};

unsafe extern "C" {
    #[link_name = "DOSCALLS.324"]
    fn DosCreateEventSem(name: *const u8, phev: *mut u32, attr: u32, posted: u32) -> u32;
    #[link_name = "DOSCALLS.325"]
    fn DosOpenEventSem(name: *const u8, phev: *mut u32) -> u32;
    #[link_name = "DOSCALLS.326"]
    fn DosCloseEventSem(hev: u32) -> u32;
    #[link_name = "DOSCALLS.327"]
    fn DosResetEventSem(hev: u32, pul: *mut u32) -> u32;
    #[link_name = "DOSCALLS.328"]
    fn DosPostEventSem(hev: u32) -> u32;
    #[link_name = "DOSCALLS.329"]
    fn DosWaitEventSem(hev: u32, ms: u32) -> u32;
    #[link_name = "DOSCALLS.368"]
    fn DosQuerySysState(list: u32, level: u32, pid: u32, tid: u32, buf: *mut u8, cb: u32) -> u32;
}

/// Does thread `tid` of process `pid` still run? (DosQuerySysState; yes
/// when it cannot tell.)
fn thread_alive(pid: u32, tid: u32) -> bool {
    let mut buf = alloc::vec![0u8; 0x10000];
    // QS_PROCESS
    if unsafe { DosQuerySysState(1, 0, pid, 0, buf.as_mut_ptr(), buf.len() as u32) } != 0 {
        return true;
    }
    let base = buf.as_ptr() as usize;
    let rd32 = |a: usize| -> Option<u32> {
        (a >= base && a + 4 <= base + buf.len()).then(|| u32::from_le_bytes(buf[a - base..a - base + 4].try_into().unwrap()))
    };
    let rd16 = |a: usize| -> Option<u16> {
        (a >= base && a + 2 <= base + buf.len()).then(|| u16::from_le_bytes(buf[a - base..a - base + 2].try_into().unwrap()))
    };
    let Some(proc_) = rd32(base + 4).map(|p| p as usize) else { return true };
    // The process record (QS_PROCESS 1): gone with the process.
    if rd32(proc_) != Some(1) || rd16(proc_ + 8) != Some(pid as u16) {
        return false;
    }
    let (Some(thr), Some(n)) = (rd32(proc_ + 4), rd16(proc_ + 26)) else { return true };
    (0..n as usize).any(|i| rd16(thr as usize + i * 28 + 4) == Some(tid as u16))
}

const DC_SEM_SHARED: u32 = 1;

// ---- Waking queues ----

/// Shared event semaphores of other processes this process has opened.
static OPENED: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

/// Make sure this process may post `sem` (created by process `owner`).
fn open_sem(sem: u32, owner: u32) -> bool {
    if owner == pid() || OPENED.iter().any(|s| s.load(Ordering::Relaxed) == sem) {
        return true;
    }
    let mut h = sem;
    if unsafe { DosOpenEventSem(core::ptr::null(), &mut h) } != 0 {
        return false;
    }
    match OPENED.iter().find(|s| s.load(Ordering::Relaxed) == 0) {
        Some(slot) => slot.store(sem, Ordering::Relaxed),
        // Table full: forget one (it stays open).
        None => OPENED[sem as usize % OPENED.len()].store(sem, Ordering::Relaxed),
    }
    true
}

/// Post a queue's semaphore.
pub fn wake_queue(q: &Queue) {
    if open_sem(q.sem, q.pid) {
        unsafe { DosPostEventSem(q.sem) };
    }
}

/// Wake the threads of the queues that got messages or something to
/// paint (called as the PM lock is released).
pub fn wake_pending() {
    let Some(s) = state::get() else { return };
    if s.wake.is_empty() && !s.desk.wake_pending() {
        return;
    }
    let mut set = core::mem::take(&mut s.wake);
    let t = now();
    for q in s.desk.take_wake() {
        if let Some(x) = s.queues.get_mut(&q) {
            x.msgs.arrived(t);
        }
        set.insert(q);
    }
    let mut server = false;
    for q in set {
        let Some(x) = s.queues.get(&q) else { continue };
        server |= x.hung;
        wake_queue(x);
    }
    // The server paints for queues that do not respond.
    if server {
        let p = s.pointer;
        if let Some(x) = s.queues.get_mut(&s.server_queue) {
            if !x.msgs.iter().any(|m| m.msg == crate::server::WM_RS2_GHOSTS) {
                let m = QMsg { hwnd: HWND_DESKTOP, msg: crate::server::WM_RS2_GHOSTS, mp1: 0, mp2: 0, time: t, x: p.x, y: p.y, reserved: 0 };
                x.msgs.post(m);
            }
            wake_queue(x);
        }
    }
}

/// Queue a message for queue `q` (WM_MOUSEMOVE coalesced).
pub fn post_queue(q: u32, m: QMsg) -> bool {
    let s = st();
    let Some(queue) = s.queues.get_mut(&q) else { return false };
    if m.msg == WM_MOUSEMOVE {
        queue.msgs.post_mouse_move(m);
    } else {
        queue.msgs.post(m);
    }
    s.wake.insert(q);
    true
}

pub fn qmsg(h: u32, msg: u32, mp1: u32, mp2: u32) -> QMsg {
    let p = st().pointer;
    QMsg { hwnd: h, msg, mp1, mp2, time: now(), x: p.x, y: p.y, reserved: 0 }
}

/// Queue a message for the window's thread (hwnd 0: the caller's queue).
pub fn post(h: u32, msg: u32, mp1: u32, mp2: u32) -> bool {
    let s = st();
    let q = if h == 0 { s.my_queue() } else { s.queue_of(h) };
    post_queue(q, qmsg(h, msg, mp1, mp2))
}

// ---- Sending ----

/// Window procedures in PMWIN itself (built-in classes, WinDefWindowProc
/// and friends passed as procedures) may run with the lock held.
fn pmwin_code(p: u32) -> bool {
    unsafe extern "C" {
        static __text_start: u8;
        static __text_end: u8;
    }
    let (a, b) = (&raw const __text_start as u32, &raw const __text_end as u32);
    (a..b).contains(&p)
}

/// Call a window procedure on the calling thread (application code runs
/// without the lock).
pub fn call(p: u32, h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let f: WndProc = unsafe { core::mem::transmute(p as usize) };
    if pmwin_code(p) && !crate::cb16::is_stub(p) {
        f(h, msg, mp1, mp2)
    } else {
        lock::unlocked(|| f(h, msg, mp1, mp2))
    }
}

/// Send a message: a window of the calling thread gets it at once, one of
/// another thread through its queue while the caller waits for the reply.
/// The send message hooks see it first, in the sender.
pub fn send(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let (mut h, mut msg, mut mp1, mut mp2) = (h, msg, mp1, mp2);
    if !st().hooks.is_empty() {
        crate::hooks::send_msg(&mut h, &mut msg, &mut mp1, &mut mp2);
    }
    deliver(h, msg, mp1, mp2)
}

/// `send` past the hooks.
fn deliver(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let s = st();
    let Some((p, q)) = s.desk.get(h).map(|w| (w.proc_, w.queue)).filter(|&(p, _)| p != 0) else { return 0 };
    // A queue the caller took over with WinThreadAssocQueue is its own:
    // the debugger's pump thread dispatches the main thread's windows
    // (Open Watcom's wdw with a remote trap file); sending to them through
    // the queue it serves itself recursed until its stack overflowed.
    let other = q != s.my_queue() && s.queues.get(&q).is_some_and(|x| x.pid != pid() || x.tid != state::tid());
    if !other {
        return call(p, h, msg, mp1, mp2);
    }
    let mine = s.my_queue();
    let id = s.next_sent;
    s.next_sent = s.next_sent.wrapping_add(1).max(1);
    // The PM server never waits for an application.
    let reply = !s.is_server();
    // SWPs (mp1) and OWNERITEMs (mp2) in the sender's memory go to another
    // process as a copy in the shared heap (the server's drag of OWL
    // PAINT's palette sent its stack's address, and OWL's frame trapped
    // reading it).
    let (words, second) = match msg {
        WM_ADJUSTWINDOWPOS => (9, false),
        WM_WINDOWPOSCHANGED => (18, false),
        crate::ctl::WM_DRAWITEM | crate::ctl::WM_MEASUREITEM => (size_of::<crate::ctl::OwnerItem>() / 4, true),
        _ => (0, false),
    };
    let at = if second { mp2 } else { mp1 };
    let mut copy: Option<alloc::vec::Vec<u32>> = None;
    let (mut sent_mp1, mut sent_mp2) = (mp1, mp2);
    if words != 0 && at != 0 && s.queues.get(&q).is_some_and(|x| x.pid != pid()) {
        let mut v: alloc::vec::Vec<u32> = (0..words).map(|i| unsafe { (at as *const u32).add(i).read_unaligned() }).collect();
        *(if second { &mut sent_mp2 } else { &mut sent_mp1 }) = v.as_mut_ptr() as u32;
        copy = Some(v);
    }
    let own = if reply { None } else { copy.take() };
    let s = st();
    if let Some(queue) = s.queues.get_mut(&q) {
        queue.sent.push_back(Sent { id, hwnd: h, msg, mp1: sent_mp1, mp2: sent_mp2, from: mine, reply, own });
        queue.msgs.arrived(now());
    }
    s.wake.insert(q);
    if !reply {
        return 0;
    }
    let before = s.queues.get_mut(&mine).and_then(|x| x.awaiting.replace((h, msg)));
    let r = wait_reply(q, mine, id);
    if let Some(x) = st().queues.get_mut(&mine) {
        x.awaiting = before;
    }
    if let Some(v) = copy {
        for (i, w) in v.iter().enumerate() {
            unsafe { (at as *mut u32).add(i).write_unaligned(*w) };
        }
    }
    r
}

/// Notify a window: sent to windows of the calling thread, posted to
/// those of other threads (activation and focus changes never wait for
/// another application).
pub fn notify(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let s = st();
    let q = s.queue_of(h);
    if q != 0 && q != s.my_queue() {
        post(h, msg, mp1, mp2);
        return 0;
    }
    send(h, msg, mp1, mp2)
}

/// Wait for the reply to message `id` sent to queue `to`, answering
/// messages sent to the caller meanwhile.
fn wait_reply(to: u32, mine: u32, id: u32) -> u32 {
    loop {
        answer_sent();
        let s = st();
        if let Some(i) = s.replies.iter().position(|r| r.0 == id) {
            return s.replies.swap_remove(i).1;
        }
        // The receiver is gone (its process ended).
        if !s.queues.contains_key(&to) {
            return 0;
        }
        match s.queues.get(&mine) {
            Some(x) if x.sent.is_empty() => {
                let sem = x.sem;
                let mut n = 0;
                unsafe { DosResetEventSem(sem, &mut n) };
                // ERROR_TIMEOUT: the receiver's thread may have ended
                // without destroying its queue (nobody will answer).
                if lock::unlocked(|| unsafe { DosWaitEventSem(sem, 1000) }) == 640 {
                    let owner = st().queues.get(&to).map(|q| (q.pid, q.tid));
                    if let Some((pid, tid)) = owner {
                        if !lock::unlocked(|| thread_alive(pid, tid)) {
                            return 0;
                        }
                    }
                }
            }
            Some(_) => {}
            None => lock::sleep(1),
        }
    }
}

/// Process the messages other threads sent to the caller's queue.
pub fn answer_sent() {
    loop {
        let s = st();
        let q = s.my_queue();
        let Some(m) = s.queues.get_mut(&q).and_then(|x| x.sent.pop_front()) else { return };
        s.queues.get_mut(&q).into_iter().for_each(|x| x.answering += 1);
        let r = if st().desk.exists(m.hwnd) { deliver(m.hwnd, m.msg, m.mp1, m.mp2) } else { 0 };
        st().queues.get_mut(&q).into_iter().for_each(|x| x.answering -= 1);
        if m.reply {
            let s = st();
            s.replies.push((m.id, r));
            if m.from != 0 {
                s.wake.insert(m.from);
            }
        }
    }
}

/// A queue went away: whoever waits for a reply from it gets 0.
pub fn abandon_sent(queue: &mut Queue) {
    let s = st();
    for m in queue.sent.drain(..) {
        if m.reply {
            s.replies.push((m.id, 0));
            if m.from != 0 {
                s.wake.insert(m.from);
            }
        }
    }
}

// ---- Debugger support (IBM's PMWIN 304-309, 994 and 995) ----

/// WinQueueFromID(hab, pid, tid): a thread's message queue.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueueFromID(_hab: u32, p: u32, t: u32) -> u32 {
    st().queues.iter().find(|(_, q)| q.pid == p && q.tid == t).map_or(0, |(&h, _)| h)
}

/// WinThreadAssocQueue(hab, hmq): the calling thread processes hmq's
/// messages (a debugger, for the thread it stopped); NULLHANDLE ends it.
#[unsafe(no_mangle)]
pub extern "C" fn WinThreadAssocQueue(_hab: u32, hmq: u32) -> u32 {
    let s = st();
    let me = (pid(), state::tid());
    s.assoc.retain(|a| (a.0, a.1) != me);
    if hmq == 0 {
        return 1;
    }
    if !s.queues.contains_key(&hmq) {
        return 0;
    }
    s.assoc.push((me.0, me.1, hmq));
    1
}

/// WinQuerySendMsg(hab, hmqSender, hmqReceiver, pqmsg): the oldest message
/// hmqSender sent to hmqReceiver that is not answered yet (any sender for
/// NULLHANDLE), in pqmsg; its handle, or 0.
#[unsafe(no_mangle)]
pub extern "C" fn WinQuerySendMsg(_hab: u32, from: u32, to: u32, pq: *mut QMsg) -> u32 {
    let Some(m) = st().queues.get(&to).and_then(|q| q.sent.iter().find(|m| from == 0 || m.from == from).map(|m| (m.hwnd, m.msg, m.mp1, m.mp2, m.id))) else { return 0 };
    if !pq.is_null() {
        unsafe { pq.write_unaligned(qmsg(m.0, m.1, m.2, m.3)) };
    }
    m.4
}

/// WinReplyMsg(hab, hmqSender, hmqReceiver, mresult): answer the oldest
/// message hmqSender sent to hmqReceiver with mresult (a debugger, for the
/// thread it stopped).
#[unsafe(no_mangle)]
pub extern "C" fn WinReplyMsg(_hab: u32, from: u32, to: u32, r: u32) -> u32 {
    let s = st();
    let Some(q) = s.queues.get_mut(&to) else { return 0 };
    let Some(i) = q.sent.iter().position(|m| from == 0 || m.from == from) else { return 0 };
    let Some(m) = q.sent.remove(i) else { return 0 };
    if m.reply {
        s.replies.push((m.id, r));
        if m.from != 0 {
            s.wake.insert(m.from);
        }
    }
    1
}

/// WinWakeThread(hmq): the queue's thread stops waiting for messages.
#[unsafe(no_mangle)]
pub extern "C" fn WinWakeThread(hmq: u32) -> u32 {
    let s = st();
    if !s.queues.contains_key(&hmq) {
        return 0;
    }
    s.wake.insert(hmq);
    1
}

/// WinLockInput(hmq, fLock): as IBM's, only NULLHANDLE (the whole
/// system's input) is accepted; rs2 does not lock input.
#[unsafe(no_mangle)]
pub extern "C" fn WinLockInput(hmq: u32, _lock: u32) -> u32 {
    (hmq == 0) as u32
}

// ---- Queues ----

#[unsafe(no_mangle)]
pub extern "C" fn WinCreateMsgQueue(_hab: u32, _cmsg: i32) -> u32 {
    let Some(s) = state::get() else { return 0 };
    if s.my_queue() != 0 {
        return 0;
    }
    let mut sem = 0;
    if unsafe { DosCreateEventSem(core::ptr::null(), &mut sem, DC_SEM_SHARED, 0) } != 0 {
        return 0;
    }
    let s = st();
    let h = s.next_hmq;
    s.next_hmq += 1;
    let q = Queue {
        pid: pid(),
        tid: state::tid(),
        sem,
        msgs: Default::default(),
        sent: Default::default(),
        menu_mode: None,
        menu_hover: false,
        accel: 0,
        msg_pos: s.pointer,
        msg_time: now(),
        hung: false,
        modal: alloc::vec::Vec::new(),
        awaiting: None,
        cp: crate::misc::queue_cp(),
        read: false,
        answering: 0,
    };
    s.queues.insert(h, q);
    // A PM program: the PM server runs while there are any.
    let me = pid();
    if !s.procs.contains(&me) {
        s.procs.push(me);
    }
    crate::server::ensure_running();
    h
}

#[unsafe(no_mangle)]
pub extern "C" fn WinDestroyMsgQueue(hmq: u32) -> u32 {
    match st().queues.get(&hmq) {
        Some(q) if q.pid == pid() => {}
        _ => return 0,
    }
    // Its windows go first.
    for h in crate::win::top_windows_of(hmq) {
        crate::win::destroy(h);
    }
    crate::gpiapi::queue_gone(st(), hmq);
    let Some(mut q) = st().queues.remove(&hmq) else { return 0 };
    abandon_sent(&mut q);
    st().timers.retain(|t| t.queue != hmq);
    unsafe { DosCloseEventSem(q.sem) };
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinPostMsg(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    post(h, msg, mp1, mp2) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinPostQueueMsg(hmq: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    post_queue(hmq, qmsg(0, msg, mp1, mp2)) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSendMsg(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    send(h, msg, mp1, mp2)
}

/// WinBroadcastMsg(hwnd, msg, mp1, mp2, rgf): BMSG_SEND (1),
/// BMSG_POSTQUEUE (2: every queue), BMSG_DESCENDANTS (4), BMSG_FRAMEONLY
/// (8).
#[unsafe(no_mangle)]
pub extern "C" fn WinBroadcastMsg(parent: u32, msg: u32, mp1: u32, mp2: u32, fl: u32) -> u32 {
    if fl & 2 != 0 {
        let qs: alloc::vec::Vec<u32> = st().queues.keys().copied().collect();
        for q in qs {
            post_queue(q, qmsg(0, msg, mp1, mp2));
        }
        return 1;
    }
    let mut all = alloc::vec::Vec::new();
    let mut stack = st().desk.get(parent).map_or(alloc::vec::Vec::new(), |w| w.children.clone());
    while let Some(k) = stack.pop() {
        all.push(k);
        if fl & 4 != 0 {
            stack.extend(st().desk.get(k).map_or(alloc::vec::Vec::new(), |w| w.children.clone()));
        }
    }
    for k in all {
        if fl & 8 != 0 && !st().frames.contains_key(&k) {
            continue;
        }
        if fl & 1 != 0 {
            send(k, msg, mp1, mp2);
        } else {
            post(k, msg, mp1, mp2);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinDispatchMsg(_hab: u32, pq: *const QMsg) -> u32 {
    if pq.is_null() {
        return 0;
    }
    let m = unsafe { pq.read_unaligned() };
    if m.msg == WM_TIMER && m.hwnd == 0 {
        return 0;
    }
    let before = st().desk.get(m.hwnd).map_or(0, |w| w.validated);
    let r = send(m.hwnd, m.msg, m.mp1, m.mp2);
    // A window that ignored WM_PAINT must not get it forever (one that
    // painted keeps what was invalidated while it did).
    if m.msg == WM_PAINT {
        st().desk.end_dispatch_paint(m.hwnd, before);
    }
    r
}

/// Default processing.
#[unsafe(no_mangle)]
pub extern "C" fn WinDefWindowProc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        WM_CLOSE => {
            let q = st().queue_of(h);
            post_queue(q, qmsg(0, WM_QUIT, 0, 0));
            0
        }
        WM_PAINT => {
            let hps = WinBeginPaint(h, 0, core::ptr::null_mut());
            WinEndPaint(hps);
            0
        }
        // The cursor's blink timer.
        WM_TIMER if mp1 & 0xffff == pmwin::cursor::TID_CURSOR => {
            crate::cursor::blink(h);
            0
        }
        // The mouse wheel: scroll the window's scroll bar, or its
        // parent's.
        crate::input::WM_RS2_WHEEL | crate::input::WM_RS2_HWHEEL => crate::input::default_wheel(h, msg, mp1, mp2),
        // Keys a window does not use go to its owner (a client's frame, a
        // dialog item's dialog), as in IBM's WinDefWindowProc.
        WM_CHAR => {
            let owner = ctl::owner(h);
            if owner != 0 && owner != h && st().desk.exists(owner) {
                send(owner, msg, mp1, mp2)
            } else {
                0
            }
        }
        // As IBM's: a button going down activates the window's frame (a
        // frame inside another window, such as an MDI document, comes to
        // the top and gets the focus: Borland's IDE editor), then the
        // mouse messages a window does not use go to its owner, with the
        // pointer position in the owner's coordinates.
        WM_BUTTON1DOWN..=WM_BUTTON3DBLCLK => {
            if matches!(msg, WM_BUTTON1DOWN | WM_BUTTON2DOWN | WM_BUTTON3DOWN) {
                WinSetActiveWindow(HWND_DESKTOP, h);
            }
            let owner = ctl::owner(h);
            if owner == 0 || owner == h || !st().desk.exists(owner) {
                return 0;
            }
            let mut p = PointL { x: mp1 as u16 as i16 as i32, y: (mp1 >> 16) as u16 as i16 as i32 };
            WinMapWindowPoints(h, owner, &mut p, 1);
            send(owner, msg, (p.x as u32 & 0xffff) | (p.y as u32) << 16, mp2)
        }
        // The pointer over a window that does not set its own is the
        // arrow.
        WM_MOUSEMOVE => {
            crate::pointer::set_system(pmwin::sysptr::SPTR_ARROW);
            1
        }
        // Accelerator translation goes up to the parent (frames try their
        // tables and menus); a top-level window has the system keys.
        crate::accel::WM_TRANSLATEACCEL => crate::accel::def_translate(h, mp1),
        // Help goes up to the parent (in the end a frame, which calls the
        // help hook).
        ctl::WM_HELP => {
            let parent = ctl::parent(h);
            if parent != HWND_DESKTOP && parent != pmwin::HWND_OBJECT && parent != 0 {
                send(parent, msg, mp1, mp2)
            } else {
                0
            }
        }
        // The default for WM_MENUSELECT lets the command be posted.
        ctl::WM_MENUSELECT => 1,
        _ => 0,
    }
}

// ---- Timers ----

#[unsafe(no_mangle)]
pub extern "C" fn WinStartTimer(_hab: u32, h: u32, id: u32, ms: u32) -> u32 {
    let s = st();
    let queue = if h == 0 { s.my_queue() } else { s.queue_of(h) };
    if queue == 0 {
        return 0;
    }
    s.timers.retain(|t| !(t.hwnd == h && t.id == id && t.queue == queue));
    let id = if id == 0 { 0x7fff - s.timers.len() as u32 } else { id };
    // OS/2 timers run at most at the system clock rate (31 ms): PMREXX
    // asks for 0 ms.
    let ms = ms.max(31);
    s.timers.push(state::Timer { hwnd: h, queue, id, interval: ms, next: now().wrapping_add(ms) });
    // The thread recomputes how long it may sleep.
    s.wake.insert(queue);
    id
}

#[unsafe(no_mangle)]
pub extern "C" fn WinStopTimer(_hab: u32, h: u32, id: u32) -> u32 {
    let s = st();
    let n = s.timers.len();
    s.timers.retain(|t| !(t.hwnd == h && t.id == id));
    (s.timers.len() != n) as u32
}

/// Post WM_TIMER for the queue's timers that are due; returns ms until
/// the next one (u32::MAX: none).
fn run_timers(q: u32) -> u32 {
    let s = st();
    let t = now();
    let mut next = u32::MAX;
    let mut due = alloc::vec::Vec::new();
    for tm in s.timers.iter_mut().filter(|tm| tm.queue == q) {
        let left = tm.next.wrapping_sub(t) as i32;
        if left <= 0 {
            due.push((tm.hwnd, tm.id));
            tm.next = t.wrapping_add(tm.interval);
            next = next.min(tm.interval);
        } else {
            next = next.min(left as u32);
        }
    }
    let p = s.pointer;
    for (h, id) in due {
        let Some(x) = st().queues.get_mut(&q) else { break };
        // One WM_TIMER per timer in the queue at a time.
        if x.msgs.iter().any(|m| m.msg == WM_TIMER && m.hwnd == h && m.mp1 == id) {
            continue;
        }
        // Timers are generated as the thread reads its queue: they do not
        // count as input it fails to take.
        let waited = x.msgs.waited(t);
        x.msgs.post(QMsg { hwnd: h, msg: WM_TIMER, mp1: id, mp2: 0, time: t, x: p.x, y: p.y, reserved: hooks::QMSG_TIMER });
        if waited == 0 {
            x.msgs.retrieved(t, false);
        }
    }
    next
}

// ---- The message loop ----

/// Next message for the calling thread; `remove` takes it off the queue.
/// The hooks come in as in IBM's PMWIN: a message input hook may supply
/// input first, a check message filter hook decides which messages the
/// filter takes, the input hooks see every message retrieved (and may
/// take it), the journal record hooks the keyboard and mouse messages
/// removed.
fn next_message(filter: u32, first: u32, last: u32, remove: bool, wait: bool) -> Option<QMsg> {
    let fl = remove as u32;
    loop {
        answer_sent();
        let q = st().my_queue();
        if q == 0 {
            return None;
        }
        crate::input::start_queue_read(q);
        crate::avio::poll();
        let wait_ms = run_timers(q);
        let hooked = !st().hooks.is_empty();
        if hooked {
            if let Some(mut m) = hooks::msg_input(false) {
                if remove {
                    hooks::msg_input(true);
                }
                if hooks::input(&mut m, remove) {
                    continue;
                }
                return Some(m);
            }
        }
        let s = st();
        let t = now();
        let queue = s.queues.get_mut(&q)?;
        if !queue.sent.is_empty() {
            continue;
        }
        // IBM's order: posted messages, keyboard and mouse input,
        // WM_PAINT, then WM_TIMER.
        let checked = hooked && hooks::any(hooks::HK_CHECKMSGFILTER);
        let take = |below: u8| {
            if checked {
                take_checked(q, filter, first, last, remove, fl, below)
            } else {
                st().queues.get_mut(&q)?.msgs.take_ranked(filter, first, last, remove, hooks::rank, below)
            }
        };
        let paint_ok = (first == 0 && last == 0) || (first..=last).contains(&WM_PAINT);
        let paint = || st().desk.paint_pending(q).filter(|&h| paint_ok && (filter == 0 || filter == h));
        let found = take(2).or_else(|| if paint().is_some() { None } else { take(3) });
        if let Some(mut m) = found {
            let input = m.reserved & hooks::QMSG_INPUT != 0;
            let orig_reserved = m.reserved;
            m.reserved &= !hooks::QMSG_FLAGS;
            if remove {
                let Some(queue) = st().queues.get_mut(&q) else { return None };
                queue.msg_pos = gpi::Point::new(m.x, m.y);
                queue.msg_time = m.time;
                let more = !queue.msgs.is_empty();
                queue.msgs.retrieved(t, more);
                if input && hooked {
                    hooks::journal_record(&m);
                }
                if m.msg == WM_CHAR {
                    // In menu mode the queue's keys go to the menu (also
                    // keys typed ahead of a menu that opened since).
                    if let Some(root) = crate::state::menu_mode().as_ref().map(|x| x.root) {
                        if st().desk.exists(root) {
                            m.hwnd = root;
                        }
                    }
                    accel::translate(&mut m);
                }
            }
            if hooked && hooks::input(&mut m, remove) {
                // The hook took it: off the queue.
                if !remove {
                    if let Some(x) = st().queues.get_mut(&q) {
                        let mut orig = m;
                        orig.reserved = orig_reserved;
                        x.msgs.take_msg(&orig, true);
                    }
                }
                continue;
            }
            return Some(m);
        }
        let s = st();
        if let Some(h) = paint() {
            if let Some(x) = s.queues.get_mut(&q) {
                x.msgs.retrieved(t, false);
            }
            let p = s.pointer;
            let mut m = QMsg { hwnd: h, msg: WM_PAINT, mp1: 0, mp2: 0, time: t, x: p.x, y: p.y, reserved: 0 };
            if hooked && hooks::input(&mut m, remove) {
                // Taken by the hook: as if the window ignored it.
                let before = st().desk.get(h).map_or(0, |w| w.validated);
                st().desk.end_dispatch_paint(h, before);
                continue;
            }
            return Some(m);
        }
        let queue = s.queues.get_mut(&q)?;
        queue.msgs.retrieved(t, false);
        if !wait {
            return None;
        }
        let sem = queue.sem;
        let mut n = 0;
        unsafe { DosResetEventSem(sem, &mut n) };
        queue.msgs.set_waiting(true);
        lock::wait(|| unsafe { DosWaitEventSem(sem, wait_ms) });
        if let Some(x) = st().queues.get_mut(&q) {
            x.msgs.set_waiting(false);
        }
    }
}

/// The first message for `filter` that the check message filter hooks
/// let through (they decide instead of the range `first..=last`).
fn take_checked(q: u32, filter: u32, first: u32, last: u32, remove: bool, fl: u32, below: u8) -> Option<QMsg> {
    let mut cands: alloc::vec::Vec<QMsg> = st().queues.get(&q)?.msgs.for_window(filter).filter(|m| hooks::rank(m) < below).copied().collect();
    cands.sort_by_key(hooks::rank);
    for c in cands {
        let mut shown = c;
        shown.reserved &= !hooks::QMSG_FLAGS;
        let skip = hooks::check_filter(&shown, first, last, fl).unwrap_or(false);
        if !skip {
            if let Some(m) = st().queues.get_mut(&q)?.msgs.take_msg(&c, remove) {
                return Some(m);
            }
        }
    }
    None
}

/// WinGetMsg(hab, pqmsg, hwndFilter, msgFirst, msgLast): FALSE for WM_QUIT.
#[unsafe(no_mangle)]
pub extern "C" fn WinGetMsg(_hab: u32, pq: *mut QMsg, filter: u32, first: u32, last: u32) -> u32 {
    let m = next_message(filter, first, last, true, true).unwrap_or(QMsg { msg: WM_QUIT, ..Default::default() });
    if !pq.is_null() {
        unsafe { pq.write_unaligned(m) };
    }
    (m.msg != WM_QUIT) as u32
}

/// WinWaitMsg(hab, msgFirst, msgLast): waits until a message in the range
/// is in the queue (it stays there).
#[unsafe(no_mangle)]
pub extern "C" fn WinWaitMsg(_hab: u32, first: u32, last: u32) -> u32 {
    next_message(0, first, last, false, true).is_some() as u32
}

/// WinPeekMsg(hab, pqmsg, hwndFilter, msgFirst, msgLast, fl): PM_REMOVE = 1.
#[unsafe(no_mangle)]
pub extern "C" fn WinPeekMsg(_hab: u32, pq: *mut QMsg, filter: u32, first: u32, last: u32, fl: u32) -> u32 {
    match next_message(filter, first, last, fl & 1 != 0, false) {
        Some(m) => {
            if !pq.is_null() {
                unsafe { pq.write_unaligned(m) };
            }
            1
        }
        None => 0,
    }
}

/// WinQueryQueueStatus(hwndDesktop): QS_* bits of what waits (the high
/// word, what was added since the last call, is the same here).
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryQueueStatus(_desk: u32) -> u32 {
    const QS_KEY: u32 = 0x0001;
    const QS_MOUSEBUTTON: u32 = 0x0002;
    const QS_MOUSEMOVE: u32 = 0x0004;
    const QS_TIMER: u32 = 0x0008;
    const QS_PAINT: u32 = 0x0010;
    const QS_POSTMSG: u32 = 0x0020;
    const QS_SENDMSG: u32 = 0x0400;
    let q = st().my_queue();
    if q != 0 {
        // Timers that are due count, as they do for WinPeekMsg.
        run_timers(q);
    }
    let s = st();
    let Some(queue) = s.queues.get(&q) else { return 0 };
    let mut fs = 0;
    for m in queue.msgs.iter() {
        fs |= match m.msg {
            WM_CHAR => QS_KEY,
            0x70 => QS_MOUSEMOVE,
            0x71..=0x7f => QS_MOUSEBUTTON,
            WM_TIMER => QS_TIMER,
            _ => QS_POSTMSG,
        };
    }
    if !queue.sent.is_empty() {
        fs |= QS_SENDMSG;
    }
    if s.desk.paint_pending(q).is_some() {
        fs |= QS_PAINT;
    }
    fs | fs << 16
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryPointerPos(_desk: u32, p: *mut PointL) -> u32 {
    if p.is_null() {
        return 0;
    }
    let ptr = st().pointer;
    unsafe { p.write_unaligned(PointL { x: ptr.x, y: ptr.y }) };
    1
}

/// Pointer position when the current message was posted.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryMsgPos(_hab: u32, p: *mut PointL) -> u32 {
    let s = st();
    let pos = s.queues.get(&s.my_queue()).map_or(s.pointer, |q| q.msg_pos);
    if p.is_null() {
        return 0;
    }
    unsafe { p.write_unaligned(PointL { x: pos.x, y: pos.y }) };
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryMsgTime(_hab: u32) -> u32 {
    let s = st();
    s.queues.get(&s.my_queue()).map_or(now(), |q| q.msg_time)
}

#[unsafe(no_mangle)]
pub extern "C" fn WinGetCurrentTime(_hab: u32) -> u32 {
    now()
}

#[unsafe(no_mangle)]
pub extern "C" fn WinSetCapture(_desk: u32, h: u32) -> u32 {
    st().capture = h;
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn WinQueryCapture(_desk: u32) -> u32 {
    st().capture
}

/// WinQueryQueueInfo(hmq, pmqi, cbCopy): MQINFO (cb, pid, tid, cmsgs,
/// pReserved), as much as fits in cbCopy.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryQueueInfo(hmq: u32, p: *mut u8, cb: u32) -> u32 {
    let s = st();
    // HMQ_CURRENT: the caller's queue (the Open Class library asks so
    // whether the thread has one).
    let hmq = if hmq == 1 { s.my_queue() } else { hmq };
    let Some(q) = s.queues.get(&hmq) else { return 0 };
    if p.is_null() {
        return 0;
    }
    let info = [20u32, q.pid, q.tid, q.msgs.iter().count() as u32, 0];
    let bytes: alloc::vec::Vec<u8> = info.iter().flat_map(|v| v.to_le_bytes()).collect();
    let n = (cb as usize).min(bytes.len());
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, n) };
    1
}
