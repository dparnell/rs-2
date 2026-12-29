//! Out-of-process COM: the channel between processes, object references,
//! local servers and the running object table.
//!
//! Each thread that has objects other processes use (an apartment) has a
//! hidden window ("Rs2OleApartment"). A call is a SendMessage of
//! WM_RS2OLE to the window of the object's apartment, its request in
//! shared memory given to that process: the call runs on the apartment's
//! thread, from its message loop, as in a Windows single-threaded
//! apartment, and the caller answers calls back to it (other processes'
//! sends) while it waits. The reply comes back the same way: shared
//! memory given to the caller, its address the message's result.
//!
//! The multi-threaded apartment's window has a thread of its own, which
//! gives the calls to worker threads (mta_window), as the MTA's threads
//! need read no messages: the window answers PENDING, and the worker
//! sends the reply to the caller's window (WM_RS2OLE_REPLY). The caller
//! waits for it as CoWaitForMultipleHandles does.
//!
//! An object reference names an object's stub (stub.rs): the apartment's
//! window, the stub's number, the process and the interface. Each
//! reference sent carries one reference on the stub, which the receiving
//! process's proxy (proxy.rs) gives back when it is released (a posted
//! WM_RS2OLE). A reference that comes back to the process that has the
//! object is the object itself.
//!
//! Classes registered with CoRegisterClassObject for CLSCTX_LOCAL_SERVER
//! and objects registered with RegisterActiveObject are in a table in
//! named shared memory (\SHAREMEM\W32\COMCLASS, under the mutex
//! \SEM32\W32\COMCLASS). CoGetClassObject for a local server finds the
//! class there, or starts the program HKCR\CLSID\{clsid}\LocalServer32
//! names with "-Embedding" and waits for it to register the class.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::com::{class_key, guid_string, Guid, IID_IUNKNOWN};
use crate::invoke::call_stdcall;
use crate::wire::{Rd, Res, W};
use crate::{handle, thunk, GetCurrentProcessId, GetCurrentThreadId, Global, Sleep, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, S_OK};

pub const WM_RS2OLE: u32 = 0x7f53;
const WM_RS2OLE_NUDGE: u32 = 0x7f54;
/// A worker's reply: the request's number, the reply's address.
const WM_RS2OLE_REPLY: u32 = 0x7f55;
/// Calls from this process's other apartments (inproc.rs): one to make,
/// an object's references to give back.
pub const WM_RS2OLE_HERE: u32 = 0x7f56;
pub const WM_RS2OLE_DROP: u32 = 0x7f57;
/// The answer to a request a worker thread has taken.
const PENDING: u32 = 1;
const INFINITE: u32 = u32::MAX;
pub const OP_CALL: u32 = 1;
pub const OP_QI: u32 = 2;
pub const OP_RELEASE: u32 = 3;

pub const RPC_E_DISCONNECTED: u32 = 0x8001_0108;
pub const RPC_E_SERVER_DIED: u32 = 0x8001_0007;
pub const CO_E_SERVER_EXEC_FAILURE: u32 = 0x8008_0005;
pub const CO_E_OBJNOTREG: u32 = 0x8004_01fb;
pub const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
pub const MK_E_UNAVAILABLE: u32 = 0x8004_01e3;

// ---- USER32, loaded when first needed (console programs that use
// W32OLE for BSTRs need no window manager) ----

#[derive(Clone, Copy)]
struct User {
    register_class: usize,
    create_window: usize,
    def_proc: usize,
    send: usize,
    post: usize,
    peek: usize,
    get: usize,
    dispatch: usize,
    is_window: usize,
}

static USER: Global<Option<User>> = Global::new(None);

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> usize;
    #[link_name = "W32KERN.CreateProcessW"]
    fn CreateProcessW(app: *const u16, cmd: *mut u16, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: *const u16, si: *const u8, pi: *mut usize) -> i32;
    #[link_name = "W32KERN.WaitForSingleObject"]
    fn WaitForSingleObject(h: u32, ms: u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.CreateThread"]
    fn CreateThread(sa: usize, stack: usize, f: usize, arg: usize, flags: u32, tid: *mut u32) -> u32;
    #[link_name = "W32KERN.CreateEventW"]
    fn CreateEventW(sa: usize, manual: i32, set: i32, name: *const u16) -> u32;
    #[link_name = "W32KERN.SetEvent"]
    fn SetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.CreateSemaphoreW"]
    fn CreateSemaphoreW(sa: usize, n: i32, max: i32, name: *const u16) -> u32;
    #[link_name = "W32KERN.ReleaseSemaphore"]
    fn ReleaseSemaphore(h: u32, n: i32, prev: *mut i32) -> i32;
}

fn user() -> Option<User> {
    if let Some(u) = USER.with(|u| *u) {
        return Some(u);
    }
    let h = unsafe { LoadLibraryA(c"USER32.DLL".as_ptr() as *const u8) };
    if h == 0 {
        return None;
    }
    let f = |n: &core::ffi::CStr| unsafe { GetProcAddress(h, n.as_ptr() as *const u8) };
    let u = User {
        register_class: f(c"RegisterClassW"),
        create_window: f(c"CreateWindowExW"),
        def_proc: f(c"DefWindowProcW"),
        send: f(c"SendMessageW"),
        post: f(c"PostMessageW"),
        peek: f(c"PeekMessageW"),
        get: f(c"GetMessageW"),
        dispatch: f(c"DispatchMessageW"),
        is_window: f(c"IsWindow"),
    };
    USER.with(|x| *x = Some(u));
    Some(u)
}

fn call(f: usize, args: &[usize]) -> usize {
    if f == 0 {
        return 0;
    }
    unsafe { call_stdcall(f, args).0 }
}

/// SendMessage, PostMessage to an apartment's window.
/// (Addresses among the parameters are below 4 GB: all a message carries.)
pub fn send_message(h: u32, msg: u32, wp: u32, lp: usize) -> u32 {
    call(user().map_or(0, |u| u.send), &[handle(h), msg as usize, wp as usize, lp]) as u32
}

pub fn post_message(h: u32, msg: u32, wp: u32, lp: usize) -> u32 {
    call(user().map_or(0, |u| u.post), &[handle(h), msg as usize, wp as usize, lp]) as u32
}

/// Answer other processes' sends to this thread (while it waits).
pub fn pump() {
    if let Some(u) = user() {
        let mut msg = [0usize; 7];
        // PM_NOREMOVE: looking answers the messages sent to us.
        call(u.peek, &[msg.as_mut_ptr() as usize, 0, 0, 0, 0]);
    }
}

// ---- Apartments ----

/// Each thread's apartment window: (thread, window).
static APTS: Global<Vec<(u32, u32)>> = Global::new(Vec::new());
/// The apartment windows with a WM_RS2OLE_NUDGE posted.
static NUDGED: Global<Vec<u32>> = Global::new(Vec::new());
static CLASS: Global<bool> = Global::new(false);

pub fn pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

/// The calling thread's apartment window, 0 if it has none yet.
pub fn apartment_window() -> u32 {
    let tid = unsafe { GetCurrentThreadId() };
    APTS.with(|a| a.iter().find(|e| e.0 == tid).map_or(0, |e| e.1))
}

/// The window calls to the calling thread's objects go to: its own (made
/// on first use), or the multi-threaded apartment's.
pub fn apartment() -> Res<u32> {
    if crate::context::in_mta() { mta_window() } else { own_window() }
}

/// The calling thread's own window.
pub fn own_window() -> Res<u32> {
    let tid = unsafe { GetCurrentThreadId() };
    let u = user().ok_or(E_FAIL)?;
    if let Some(h) = APTS.with(|a| a.iter().find(|e| e.0 == tid).map(|e| e.1)) {
        if call(u.is_window, &[handle(h)]) as u32 != 0 {
            return Ok(h);
        }
        // (An ended thread's, whose number this one has got.)
        APTS.with(|a| a.retain(|e| e.1 != h));
    }
    let name: Vec<u16> = "Rs2OleApartment\0".encode_utf16().collect();
    let hinst = unsafe { GetModuleHandleW(core::ptr::null()) };
    if !CLASS.with(|c| core::mem::replace(c, true)) {
        // WNDCLASSW
        // (style; the procedure; two counts; instance, icon, cursor,
        // brush, menu; the name.)
        let mut wc = [0usize; 10];
        wc[1] = __apt_wndproc as unsafe extern "C" fn() as usize;
        let i = if crate::PTR == 8 { 3 } else { 4 };
        (wc[i], wc[i + 5]) = (hinst, name.as_ptr() as usize);
        call(u.register_class, &[wc.as_ptr() as usize]);
    }
    let title: Vec<u16> = "OLEChannelWnd\0".encode_utf16().collect();
    // A message-only window (HWND_MESSAGE).
    let h = call(u.create_window, &[0, name.as_ptr() as usize, title.as_ptr() as usize, 0x8000_0000, 0, 0, 0, 0, handle(0xffff_fffd), 0, hinst, 0]) as u32;
    if h == 0 {
        return Err(E_FAIL);
    }
    APTS.with(|a| a.push((tid, h)));
    Ok(h)
}

unsafe extern "stdcall" fn apt_wndproc(hwnd: usize, msg: u32, wparam: usize, lparam: usize) -> usize {
    let (h, wp, lp) = (hwnd as u32, wparam as u32, lparam as u32);
    if msg == WM_RS2OLE_REPLY {
        let waits = REPLIES.with(|r| {
            r.iter_mut().find(|e| e.0 == wp).map(|e| {
                e.1 = Some(lp);
                e.2
            })
        });
        match waits {
            Some(ev) => unsafe { SetEvent(ev) },
            None => {
                if lp != 0 {
                    take(lp);
                }
                0
            }
        };
        return 1;
    }
    if msg == WM_RS2OLE_HERE || msg == WM_RS2OLE_DROP {
        unsafe { if msg == WM_RS2OLE_HERE { crate::inproc::serve(lparam) } else { crate::inproc::drop_manager(lparam) } };
        return 1;
    }
    if msg == WM_RS2OLE && MTA_WINDOW.with(|m| *m == h) {
        return to_worker(wp, lparam) as usize;
    }
    if msg == WM_RS2OLE {
        let r = unsafe { serve(wp, lp) };
        // Windows' COM posts its calls: the server's own message loop
        // dispatches them, then has its idle time (Graph draws its chart
        // and tells its container there). A message sent doesn't wake the
        // loop, so one posted follows.
        if wp != OP_RELEASE && !NUDGED.with(|n| n.contains(&h)) {
            NUDGED.with(|n| n.push(h));
            call(user().map_or(0, |u| u.post), &[hwnd, WM_RS2OLE_NUDGE as usize, 0, 0]);
        }
        return r as usize;
    }
    if msg == WM_RS2OLE_NUDGE {
        NUDGED.with(|n| n.retain(|w| *w != h));
        return 0;
    }
    let def = user().map_or(0, |u| u.def_proc);
    call(def, &[hwnd, msg as usize, wparam, lparam])
}

thunk!(__apt_wndproc, apt_wndproc, 4);

// ---- The multi-threaded apartment ----

/// Its window, 0 until an object of it goes to another process.
static MTA_WINDOW: Global<u32> = Global::new(0);

/// Requests for its worker threads: (operation, address); how many
/// workers wait for one, and the semaphore that counts the requests.
struct Work {
    queue: VecDeque<(u32, usize)>,
    idle: u32,
    sem: u32,
}

static WORK: Global<Work> = Global::new(Work { queue: VecDeque::new(), idle: 0, sem: 0 });

fn mta_window() -> Res<u32> {
    let h = MTA_WINDOW.with(|m| *m);
    if h != 0 {
        return Ok(h);
    }
    user().ok_or(E_FAIL)?;
    unsafe {
        let sem = CreateSemaphoreW(0, 0, 0x7fff_ffff, core::ptr::null());
        if WORK.with(|w| w.sem == 0 && core::mem::replace(&mut w.sem, sem) == 0) {
            let ready = CreateEventW(0, 1, 0, core::ptr::null());
            let t = CreateThread(0, 0, __mta_listen as unsafe extern "C" fn() as usize, ready as usize, 0, core::ptr::null_mut());
            if t != 0 {
                CloseHandle(t);
                WaitForSingleObject(ready, INFINITE);
            }
            CloseHandle(ready);
        } else {
            // Another thread is making it.
            CloseHandle(sem);
            for _ in 0..500 {
                if MTA_WINDOW.with(|m| *m) != 0 {
                    break;
                }
                Sleep(10);
            }
        }
    }
    let h = MTA_WINDOW.with(|m| *m);
    if h != 0 { Ok(h) } else { Err(E_FAIL) }
}

unsafe extern "stdcall" fn mta_listen(ready: usize) -> u32 {
    crate::context::CoInitializeEx(0, 0);
    let h = own_window().unwrap_or(0);
    MTA_WINDOW.with(|m| *m = h);
    unsafe { SetEvent(ready as u32) };
    let Some(u) = user().filter(|_| h != 0) else { return 1 };
    let mut msg = [0usize; 7];
    while call(u.get, &[msg.as_mut_ptr() as usize, 0, 0, 0]) as i32 > 0 {
        call(u.dispatch, &[msg.as_ptr() as usize]);
    }
    0
}

thunk!(__mta_listen, mta_listen, 1);

/// Have the MTA serve a call of this process (inproc.rs: WM_RS2OLE_HERE
/// or WM_RS2OLE_DROP); false if there are no workers.
pub fn in_process(op: u32, p: usize) -> bool {
    mta_window().is_ok() && to_worker(op, p) == PENDING
}

/// Wait for an event, answering calls meanwhile.
pub fn wait_event(ev: u32) {
    let mut i = 0;
    while unsafe { crate::context::wait_for_handles(true, 0, INFINITE, 1, &crate::handle(ev), &mut i) } != S_OK {
        unsafe { Sleep(1) };
    }
}

/// An event for `wait_event`.
pub fn new_event() -> u32 {
    unsafe { CreateEventW(0, 1, 0, core::ptr::null()) }
}

pub fn signal(ev: u32) {
    unsafe { SetEvent(ev) };
}

pub fn close_event(ev: u32) {
    unsafe { CloseHandle(ev) };
}

/// Have a worker thread serve a request: a waiting one or a new one, so
/// that a call that takes long holds up no other.
fn to_worker(op: u32, p: usize) -> u32 {
    let (sem, new) = WORK.with(|w| {
        w.queue.push_back((op, p));
        (w.sem, w.idle < w.queue.len() as u32)
    });
    unsafe {
        ReleaseSemaphore(sem, 1, core::ptr::null_mut());
        if new {
            let t = CreateThread(0, 0, __mta_worker as unsafe extern "C" fn() as usize, sem as usize, 0, core::ptr::null_mut());
            CloseHandle(t);
        }
    }
    PENDING
}

unsafe extern "stdcall" fn mta_worker(sem: usize) -> u32 {
    crate::context::CoInitializeEx(0, 0);
    loop {
        WORK.with(|w| w.idle += 1);
        // (One that has had nothing to do for a minute ends.)
        let r = unsafe { WaitForSingleObject(sem as u32, 60_000) };
        let job = WORK.with(|w| {
            w.idle -= 1;
            if r == 0 { w.queue.pop_front() } else { None }
        });
        let Some((op, p)) = job else {
            if r == 0 {
                continue;
            }
            break;
        };
        if op == WM_RS2OLE_HERE {
            unsafe { crate::inproc::serve_mta(p) };
            continue;
        }
        if op == WM_RS2OLE_DROP {
            unsafe { crate::inproc::drop_manager(p) };
            continue;
        }
        let (apt, id) = unsafe { origin(p as u32) };
        let reply = unsafe { serve(op, p as u32) };
        if op != OP_RELEASE {
            call(user().map_or(0, |u| u.send), &[handle(apt), WM_RS2OLE_REPLY as usize, id as usize, reply as usize]);
        }
    }
    crate::context::CoUninitialize();
    0
}

thunk!(__mta_worker, mta_worker, 1);

/// Requests whose reply a worker sends: (number, the reply's address
/// once it is here, the event that tells).
static REPLIES: Global<Vec<(u32, Option<u32>, u32)>> = Global::new(Vec::new());
static REQUESTS: Global<u32> = Global::new(0);

/// The reply to request `id`, once a worker of process `to` has it.
fn wait_reply(id: u32, ev: u32, to: u32) -> u32 {
    loop {
        if let Some(p) = REPLIES.with(|r| r.iter().find(|e| e.0 == id).and_then(|e| e.1)) {
            return p;
        }
        let mut i = 0;
        let r = unsafe { crate::context::wait_for_handles(true, 0, 1000, 1, &crate::handle(ev), &mut i) };
        if r != S_OK && !alive(to) {
            return 0;
        }
    }
}

// ---- Messages in shared memory ----

unsafe extern "C" {
    #[link_name = "DOSCALLS.303"]
    fn DosGiveSharedMem(p: *mut u8, pid: u32, flags: u32) -> u32;
}

/// Shared memory with `data` (a u32 length first), given to process
/// `to` (and no longer this one's).
fn give(data: &[u8], to: u32) -> Option<u32> {
    let mut p: *mut u8 = core::ptr::null_mut();
    let n = data.len() + 4;
    let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE;
    if unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), n as u32, fl) } != 0 {
        return None;
    }
    unsafe {
        (p as *mut u32).write(data.len() as u32);
        core::ptr::copy_nonoverlapping(data.as_ptr(), p.add(4), data.len());
        if to != pid() {
            if DosGiveSharedMem(p, to, os2::PAG_READ | os2::PAG_WRITE) != 0 {
                os2::DosFreeMem(p);
                return None;
            }
            os2::DosFreeMem(p);
        }
    }
    Some(p as u32)
}

/// Take a message given to this process: its bytes (the memory freed).
fn take(p: u32) -> Vec<u8> {
    let b = p as *mut u8;
    unsafe {
        let n = (b as *const u32).read() as usize;
        let v = core::slice::from_raw_parts(b.add(4), n).to_vec();
        os2::DosFreeMem(b);
        v
    }
}

/// Send a request to an apartment of process `to`: the reply's bytes.
pub fn request(apt: u32, to: u32, op: u32, body: &[u8]) -> Res<Vec<u8>> {
    let u = user().ok_or(E_FAIL)?;
    let mut w = W::default();
    let id = REQUESTS.with(|n| {
        *n = n.wrapping_add(1);
        *n
    });
    w.u32(pid());
    w.u32(own_window()?);
    w.u32(id);
    w.0.extend_from_slice(body);
    let p = give(&w.0, to).ok_or(E_OUTOFMEMORY)?;
    // (The worker's reply may be here before the answer that there is one.)
    let ev = unsafe { CreateEventW(0, 1, 0, core::ptr::null()) };
    REPLIES.with(|r| r.push((id, None, ev)));
    let mut r = call(u.send, &[handle(apt), WM_RS2OLE as usize, op as usize, p as usize]) as u32;
    if r == PENDING {
        r = wait_reply(id, ev, to);
    }
    REPLIES.with(|r| r.retain(|e| e.0 != id));
    unsafe { CloseHandle(ev) };
    if r == 0 {
        if crate::tracing() {
            crate::trace(format_args!("request op {op} to {apt:#x} (process {to}): no reply"));
        }
        return Err(RPC_E_SERVER_DIED);
    }
    Ok(take(r))
}

/// Post a request (no reply): releases.
pub fn post(apt: u32, to: u32, op: u32, body: &[u8]) {
    let Some(u) = user() else { return };
    let mut w = W::default();
    w.u32(pid());
    w.u32(0);
    w.u32(0);
    w.0.extend_from_slice(body);
    if let Some(p) = give(&w.0, to) {
        if call(u.post, &[handle(apt), WM_RS2OLE as usize, op as usize, p as usize]) as u32 == 0 && to != pid() {
            // Not delivered: the memory is the other process's now; it is
            // gone with it.
        }
    }
}

/// A request's caller: its window and its number for it.
unsafe fn origin(p: u32) -> (u32, u32) {
    let p = p as *const u32;
    unsafe { (p.add(2).read(), p.add(3).read()) }
}

/// A request arriving at this apartment: the reply's address (0 for
/// none).
unsafe fn serve(op: u32, p: u32) -> u32 {
    if p == 0 {
        return 0;
    }
    let data = take(p);
    let mut r = Rd::new(&data);
    let (Ok(from), Ok(_), Ok(_)) = (r.u32(), r.u32(), r.u32()) else { return 0 };
    let reply = unsafe { crate::stub::handle(op, &mut r) };
    if op == OP_RELEASE {
        return 0;
    }
    match reply {
        Some(b) => give(&b, from).unwrap_or(0),
        None => 0,
    }
}

// ---- Object references ----

#[derive(Clone, Copy, PartialEq)]
pub struct ObjRef {
    pub apt: u32,
    pub oid: u32,
    pub pid: u32,
    pub iid: Guid,
}

impl ObjRef {
    pub fn write(&self, w: &mut W) {
        w.u32(self.apt);
        w.u32(self.oid);
        w.u32(self.pid);
        w.guid(&self.iid);
    }

    pub fn read(r: &mut Rd) -> Res<ObjRef> {
        Ok(ObjRef { apt: r.u32()?, oid: r.u32()?, pid: r.u32()?, iid: r.guid()? })
    }
}

/// A reference to an object for another process (one more reference on
/// its stub; a proxy's object gets a new reference from its owner).
pub unsafe fn export(p: usize, iid: &Guid) -> Res<ObjRef> {
    if let Some(r) = unsafe { crate::proxy::remote_of(p) } {
        // A proxy's object: a new reference from the process that has it.
        return crate::proxy::fresh_ref(&r, iid);
    }
    let apt = apartment()?;
    let oid = unsafe { crate::stub::export(p, apt) }?;
    Ok(ObjRef { apt, oid, pid: pid(), iid: *iid })
}

/// The interface pointer an object reference stands for.
pub unsafe fn import(o: &ObjRef) -> Res<usize> {
    if o.pid == pid() {
        // Back home: the object itself (the reference that came with it
        // given back).
        let p = unsafe { crate::stub::local(o.oid, &o.iid) };
        unsafe { crate::stub::release(o.oid, 1) };
        return p.ok_or(crate::E_NOINTERFACE);
    }
    unsafe { crate::proxy::import(o) }
}

// ---- The class table and the running object table ----

const SLOTS: usize = 128;
const KIND_CLASS: u32 = 1;
const KIND_RUNNING: u32 = 2;
/// What is registered in the running object table (moniker.rs): `clsid`
/// is a hash of the moniker's name, `time` the last change.
const KIND_MONIKER: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    kind: u32,
    clsid: Guid,
    apt: u32,
    oid: u32,
    pid: u32,
    flags: u32,
    cookie: u32,
    /// A REGCLS_SINGLEUSE class handed out, or one suspended.
    used: u32,
    suspended: u32,
    time: [u32; 2],
}

static TABLE: Global<(usize, u32)> = Global::new((0, 0));

unsafe extern "C" {
    #[link_name = "DOSCALLS.332"]
    fn DosOpenMutexSem(name: *const u8, phmtx: *mut u32) -> u32;
    #[link_name = "DOSCALLS.368"]
    fn DosQuerySysState(list: u32, level: u32, pid: u32, tid: u32, buf: *mut u8, cb: u32) -> u32;
}

fn table() -> Option<(*mut Entry, u32)> {
    let (t, m) = TABLE.with(|x| *x);
    if t != 0 {
        return Some((t as *mut Entry, m));
    }
    let mut mtx = 0u32;
    let name = b"\\SEM32\\W32\\COMCLASS\0";
    let rc = unsafe { os2::DosCreateMutexSem(name.as_ptr(), &mut mtx, 0, 0) };
    if rc == 285 {
        if unsafe { DosOpenMutexSem(name.as_ptr(), &mut mtx) } != 0 {
            return None;
        }
    } else if rc != 0 {
        return None;
    }
    let mem = b"\\SHAREMEM\\W32\\COMCLASS\0";
    let mut p: *mut u8 = core::ptr::null_mut();
    let size = (SLOTS * core::mem::size_of::<Entry>()) as u32;
    let rc = unsafe { os2::DosAllocSharedMem(&mut p, mem.as_ptr(), size, 0x13) };
    if rc == 183 {
        if unsafe { os2::DosGetNamedSharedMem(&mut p, mem.as_ptr(), 3) } != 0 {
            return None;
        }
    } else if rc != 0 {
        return None;
    }
    TABLE.with(|x| *x = (p as usize, mtx));
    Some((p as *mut Entry, mtx))
}

fn locked<R>(f: impl FnOnce(&mut [Entry]) -> R) -> Option<R> {
    let (t, m) = table()?;
    unsafe { os2::DosRequestMutexSem(m, 0xffff_ffff) };
    let r = f(unsafe { core::slice::from_raw_parts_mut(t, SLOTS) });
    unsafe { os2::DosReleaseMutexSem(m) };
    Some(r)
}

/// Does process `pid` still run?
fn alive(pid: u32) -> bool {
    if pid == self::pid() {
        return true;
    }
    let mut b = alloc::vec![0u8; 16 * 1024];
    if unsafe { DosQuerySysState(1, 0, pid, 0, b.as_mut_ptr(), b.len() as u32) } != 0 {
        return true;
    }
    let base = b.as_ptr() as usize;
    let p = unsafe { ((base + 4) as *const u32).read_unaligned() } as usize;
    p >= base && p + 4 <= base + b.len() && unsafe { (p as *const u32).read_unaligned() } == 1
}

static COOKIE: Global<u32> = Global::new(0);

fn add_entry(kind: u32, clsid: &Guid, r: &ObjRef, flags: u32) -> Option<u32> {
    let cookie = COOKIE.with(|c| {
        *c += 1;
        *c
    });
    locked(|t| {
        let e = t.iter_mut().find(|e| e.kind == 0 || !alive(e.pid))?;
        *e = Entry {
            kind,
            clsid: *clsid,
            apt: r.apt,
            oid: r.oid,
            pid: r.pid,
            flags,
            cookie,
            used: 0,
            suspended: (kind == KIND_CLASS && flags & 4 != 0) as u32,
            time: [0; 2],
        };
        Some(cookie)
    })
    .flatten()
}

/// Remove this process's entry `cookie`: its stub's number.
fn remove_entry(kind: u32, cookie: u32) -> Option<u32> {
    let me = pid();
    locked(|t| {
        let e = t.iter_mut().find(|e| e.kind == kind && e.cookie == cookie && e.pid == me)?;
        e.kind = 0;
        Some(e.oid)
    })
    .flatten()
}

/// A registered class's or running object's entry (a REGCLS_SINGLEUSE
/// class is marked used).
fn find_entry(kind: u32, clsid: &Guid) -> Option<Entry> {
    locked(|t| {
        let e = t.iter_mut().find(|e| e.kind == kind && e.clsid == *clsid && e.used == 0 && e.suspended == 0 && alive(e.pid))?;
        if kind == KIND_CLASS && e.flags & 3 == 0 {
            e.used = 1;
        }
        Some(*e)
    })
    .flatten()
}

/// An object of an entry: (the interface asked for).
fn entry_object(e: &Entry, iid: &Guid) -> Res<usize> {
    let r = ObjRef { apt: e.apt, oid: e.oid, pid: e.pid, iid: *iid };
    if e.pid == pid() {
        return unsafe { crate::stub::local(e.oid, iid) }.ok_or(crate::E_NOINTERFACE);
    }
    crate::proxy::remote_query(&r, iid)
}

// ---- Class objects ----

/// In-process registrations: (cookie, clsid, class object, context,
/// flags).
static LOCAL: Global<Vec<(u32, Guid, usize, u32, u32)>> = Global::new(Vec::new());

const CLSCTX_INPROC_SERVER: u32 = 1;
const CLSCTX_LOCAL_SERVER: u32 = 4;

/// A class object registered in this process for a context.
pub fn local_class(clsid: &Guid, ctx: u32) -> Option<usize> {
    LOCAL.with(|l| l.iter().find(|e| e.1 == *clsid && (e.3 & ctx != 0 || ctx & CLSCTX_LOCAL_SERVER != 0)).map(|e| e.2))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoRegisterClassObject(clsid: *const Guid, unk: usize, ctx: u32, flags: u32, cookie: *mut u32) -> u32 {
    if clsid.is_null() || unk == 0 || cookie.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { *clsid };
    unsafe { crate::add_ref(unk) };
    let c;
    if ctx & CLSCTX_LOCAL_SERVER != 0 {
        let r = match unsafe { export(unk, &IID_IUNKNOWN) } {
            Ok(r) => r,
            Err(e) => {
                unsafe { crate::release(unk) };
                return e;
            }
        };
        match add_entry(KIND_CLASS, &g, &r, flags) {
            Some(k) => c = k,
            None => {
                unsafe {
                    crate::stub::release(r.oid, 1);
                    crate::release(unk);
                }
                return E_OUTOFMEMORY;
            }
        }
    } else {
        c = COOKIE.with(|k| {
            *k += 1;
            *k | 0x8000_0000
        });
    }
    LOCAL.with(|l| l.push((c, g, unk, ctx, flags)));
    unsafe { *cookie = c };
    if crate::tracing() {
        crate::trace(format_args!("CoRegisterClassObject {} ctx {ctx:#x} flags {flags:#x}: {c}", alloc::string::String::from_utf16_lossy(&guid_string(&g))));
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoRevokeClassObject(cookie: u32) -> u32 {
    let Some((_, _, unk, ctx, _)) = LOCAL.with(|l| l.iter().position(|e| e.0 == cookie).map(|i| l.swap_remove(i))) else {
        return CO_E_OBJNOTREG;
    };
    if ctx & CLSCTX_LOCAL_SERVER != 0 {
        if let Some(oid) = remove_entry(KIND_CLASS, cookie) {
            unsafe { crate::stub::release(oid, 1) };
        }
    }
    unsafe { crate::release(unk) };
    S_OK
}

fn set_suspended(v: u32) {
    let me = pid();
    locked(|t| {
        for e in t.iter_mut().filter(|e| e.kind == KIND_CLASS && e.pid == me) {
            e.suspended = v;
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoResumeClassObjects() -> u32 {
    set_suspended(0);
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoSuspendClassObjects() -> u32 {
    set_suspended(1);
    S_OK
}

static SERVER_REFS: Global<u32> = Global::new(0);

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoAddRefServerProcess() -> u32 {
    SERVER_REFS.with(|n| {
        *n += 1;
        *n
    })
}

/// CoReleaseServerProcess: at 0 the process's classes are suspended (no
/// new activations while it shuts down).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoReleaseServerProcess() -> u32 {
    let n = SERVER_REFS.with(|n| {
        *n = n.saturating_sub(1);
        *n
    });
    if n == 0 {
        set_suspended(1);
    }
    n
}

/// The class object of a local server (another process): registered, or
/// its program started.
pub fn server_class(clsid: &Guid, iid: &Guid) -> Res<usize> {
    if let Some(e) = find_entry(KIND_CLASS, clsid) {
        return entry_object(&e, iid);
    }
    let key = class_key(clsid, "\\LocalServer32");
    let Some(cmd) = crate::typelib::reg_get(&key, "") else {
        return Err(REGDB_E_CLASSNOTREG);
    };
    let mut line = cmd.clone();
    line.extend(" -Embedding".encode_utf16());
    line.push(0);
    if crate::tracing() {
        crate::trace(format_args!("starting {}", alloc::string::String::from_utf16_lossy(&line)));
    }
    let mut si = [0usize; 17];
    si[0] = crate::at(68, 104);
    // The process, the thread, their numbers.
    let mut pi = [0usize; 4];
    if unsafe { CreateProcessW(core::ptr::null(), line.as_mut_ptr(), 0, 0, 0, 0, 0, core::ptr::null(), si.as_ptr() as *const u8, pi.as_mut_ptr()) } == 0 {
        return Err(CO_E_SERVER_EXEC_FAILURE);
    }
    unsafe { CloseHandle(pi[1] as u32) };
    let mut result = Err(CO_E_SERVER_EXEC_FAILURE);
    // Up to two minutes, as Windows waits.
    for _ in 0..2400 {
        if let Some(e) = find_entry(KIND_CLASS, clsid) {
            result = entry_object(&e, iid);
            break;
        }
        if unsafe { WaitForSingleObject(pi[0] as u32, 0) } == 0 {
            break;
        }
        pump();
        unsafe { Sleep(50) };
    }
    unsafe { CloseHandle(pi[0] as u32) };
    result
}

// ---- The running object table (RegisterActiveObject) ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterActiveObject(unk: usize, clsid: *const Guid, flags: u32, cookie: *mut u32) -> u32 {
    if unk == 0 || clsid.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    let r = match unsafe { export(unk, &IID_IUNKNOWN) } {
        Ok(r) => r,
        Err(e) => return e,
    };
    match add_entry(KIND_RUNNING, unsafe { &*clsid }, &r, flags) {
        Some(c) => {
            unsafe { *cookie = c };
            S_OK
        }
        None => {
            unsafe { crate::stub::release(r.oid, 1) };
            E_OUTOFMEMORY
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RevokeActiveObject(cookie: u32, _res: usize) -> u32 {
    match remove_entry(KIND_RUNNING, cookie) {
        Some(oid) => {
            unsafe { crate::stub::release(oid, 1) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetActiveObject(clsid: *const Guid, _res: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if clsid.is_null() {
        return E_INVALIDARG;
    }
    let Some(e) = find_entry(KIND_RUNNING, unsafe { &*clsid }) else { return MK_E_UNAVAILABLE };
    match entry_object(&e, &IID_IUNKNOWN) {
        Ok(p) => {
            unsafe { *out = p };
            S_OK
        }
        Err(r) => r,
    }
}

// ---- The running object table's entries for other processes ----

fn words(t: u64) -> [u32; 2] {
    [t as u32, (t >> 32) as u32]
}

/// Let other processes find a running object: the entry's cookie.
pub fn share_moniker(unk: usize, key: &Guid, time: u64) -> Option<u32> {
    let oid = unsafe { crate::stub::export_as(unk, apartment().ok()?, 1) }.ok()?;
    let r = ObjRef { apt: apartment().ok()?, oid, pid: pid(), iid: IID_IUNKNOWN };
    let c = add_entry(KIND_MONIKER, key, &r, 0);
    match c {
        Some(c) => note_moniker(c, time),
        None => unsafe { crate::stub::release_as(oid, 1, 1) },
    }
    c
}

pub fn unshare_moniker(cookie: u32) {
    if let Some(oid) = remove_entry(KIND_MONIKER, cookie) {
        unsafe { crate::stub::release_as(oid, 1, 1) };
    }
}

pub fn note_moniker(cookie: u32, time: u64) {
    let me = pid();
    locked(|t| {
        if let Some(e) = t.iter_mut().find(|e| e.kind == KIND_MONIKER && e.cookie == cookie && e.pid == me) {
            e.time = words(time);
        }
    });
}

/// Whether another process has the object, and when it changed.
pub fn shared_time(key: &Guid) -> Option<u64> {
    find_entry(KIND_MONIKER, key).map(|e| e.time[0] as u64 | (e.time[1] as u64) << 32)
}

/// Another process's running object (its IUnknown, a new reference).
pub fn shared_object(key: &Guid) -> Option<usize> {
    entry_object(&find_entry(KIND_MONIKER, key)?, &IID_IUNKNOWN).ok()
}

/// The CLSCTX a class context asks for in another process.
pub fn wants_local(ctx: u32) -> bool {
    ctx & CLSCTX_LOCAL_SERVER != 0
}

pub fn wants_inproc(ctx: u32) -> bool {
    ctx & (CLSCTX_INPROC_SERVER | 2) != 0
}
