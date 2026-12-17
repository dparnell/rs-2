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

use alloc::vec::Vec;

use crate::com::{class_key, guid_string, Guid, IID_IUNKNOWN};
use crate::invoke::call_stdcall;
use crate::wire::{Rd, Res, W};
use crate::{thunk, GetCurrentProcessId, GetCurrentThreadId, Global, Sleep, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, S_OK};

pub const WM_RS2OLE: u32 = 0x7f53;
const WM_RS2OLE_NUDGE: u32 = 0x7f54;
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
    register_class: u32,
    create_window: u32,
    def_proc: u32,
    send: u32,
    post: u32,
    peek: u32,
}

static USER: Global<Option<User>> = Global::new(None);

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> u32;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: u32, name: *const u8) -> u32;
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> u32;
    #[link_name = "W32KERN.CreateProcessW"]
    fn CreateProcessW(app: *const u16, cmd: *mut u16, pa: u32, ta: u32, inherit: i32, flags: u32, env: u32, dir: *const u16, si: *const u8, pi: *mut u32) -> i32;
    #[link_name = "W32KERN.WaitForSingleObject"]
    fn WaitForSingleObject(h: u32, ms: u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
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
    };
    USER.with(|x| *x = Some(u));
    Some(u)
}

fn call(f: u32, args: &[u32]) -> u32 {
    if f == 0 {
        return 0;
    }
    unsafe { call_stdcall(f, args).0 }
}

/// Answer other processes' sends to this thread (while it waits).
pub fn pump() {
    if let Some(u) = user() {
        let mut msg = [0u32; 7];
        // PM_NOREMOVE: looking answers the messages sent to us.
        call(u.peek, &[msg.as_mut_ptr() as u32, 0, 0, 0, 0]);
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

/// The calling thread's apartment window (made on first use).
pub fn apartment() -> Res<u32> {
    let tid = unsafe { GetCurrentThreadId() };
    if let Some(h) = APTS.with(|a| a.iter().find(|e| e.0 == tid).map(|e| e.1)) {
        return Ok(h);
    }
    let u = user().ok_or(E_FAIL)?;
    let name: Vec<u16> = "Rs2OleApartment\0".encode_utf16().collect();
    let hinst = unsafe { GetModuleHandleW(core::ptr::null()) };
    if !CLASS.with(|c| core::mem::replace(c, true)) {
        // WNDCLASSW
        let wc: [u32; 10] = [0, __apt_wndproc as unsafe extern "C" fn() as usize as u32, 0, 0, hinst, 0, 0, 0, 0, name.as_ptr() as u32];
        call(u.register_class, &[wc.as_ptr() as u32]);
    }
    let title: Vec<u16> = "OLEChannelWnd\0".encode_utf16().collect();
    // A message-only window (HWND_MESSAGE).
    let h = call(u.create_window, &[0, name.as_ptr() as u32, title.as_ptr() as u32, 0x8000_0000, 0, 0, 0, 0, 0xffff_fffd, 0, hinst, 0]);
    if h == 0 {
        return Err(E_FAIL);
    }
    APTS.with(|a| a.push((tid, h)));
    Ok(h)
}

unsafe extern "stdcall" fn apt_wndproc(h: u32, msg: u32, wp: u32, lp: u32) -> u32 {
    if msg == WM_RS2OLE {
        let r = unsafe { serve(wp, lp) };
        // Windows' COM posts its calls: the server's own message loop
        // dispatches them, then has its idle time (Graph draws its chart
        // and tells its container there). A message sent doesn't wake the
        // loop, so one posted follows.
        if wp != OP_RELEASE && !NUDGED.with(|n| n.contains(&h)) {
            NUDGED.with(|n| n.push(h));
            call(user().map_or(0, |u| u.post), &[h, WM_RS2OLE_NUDGE, 0, 0]);
        }
        return r;
    }
    if msg == WM_RS2OLE_NUDGE {
        NUDGED.with(|n| n.retain(|w| *w != h));
        return 0;
    }
    let def = user().map_or(0, |u| u.def_proc);
    call(def, &[h, msg, wp, lp])
}

thunk!(__apt_wndproc, apt_wndproc, 4);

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
    w.u32(pid());
    w.u32(APTS.with(|a| a.iter().find(|e| e.0 == unsafe { GetCurrentThreadId() }).map_or(0, |e| e.1)));
    w.0.extend_from_slice(body);
    let p = give(&w.0, to).ok_or(E_OUTOFMEMORY)?;
    let r = call(u.send, &[apt, WM_RS2OLE, op, p]);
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
    w.0.extend_from_slice(body);
    if let Some(p) = give(&w.0, to) {
        if call(u.post, &[apt, WM_RS2OLE, op, p]) == 0 && to != pid() {
            // Not delivered: the memory is the other process's now; it is
            // gone with it.
        }
    }
}

/// A request arriving at this apartment: the reply's address (0 for
/// none).
unsafe fn serve(op: u32, p: u32) -> u32 {
    if p == 0 {
        return 0;
    }
    let data = take(p);
    let mut r = Rd::new(&data);
    let (Ok(from), Ok(_from_apt)) = (r.u32(), r.u32()) else { return 0 };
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
pub unsafe fn export(p: u32, iid: &Guid) -> Res<ObjRef> {
    if let Some(r) = unsafe { crate::proxy::remote_of(p) } {
        // A proxy's object: a new reference from the process that has it.
        return crate::proxy::fresh_ref(&r, iid);
    }
    let apt = apartment()?;
    let oid = unsafe { crate::stub::export(p, apt) }?;
    Ok(ObjRef { apt, oid, pid: pid(), iid: *iid })
}

/// The interface pointer an object reference stands for.
pub unsafe fn import(o: &ObjRef) -> Res<u32> {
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

static TABLE: Global<(u32, u32)> = Global::new((0, 0));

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
    TABLE.with(|x| *x = (p as u32, mtx));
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
fn entry_object(e: &Entry, iid: &Guid) -> Res<u32> {
    let r = ObjRef { apt: e.apt, oid: e.oid, pid: e.pid, iid: *iid };
    if e.pid == pid() {
        return unsafe { crate::stub::local(e.oid, iid) }.ok_or(crate::E_NOINTERFACE);
    }
    crate::proxy::remote_query(&r, iid)
}

// ---- Class objects ----

/// In-process registrations: (cookie, clsid, class object, context,
/// flags).
static LOCAL: Global<Vec<(u32, Guid, u32, u32, u32)>> = Global::new(Vec::new());

const CLSCTX_INPROC_SERVER: u32 = 1;
const CLSCTX_LOCAL_SERVER: u32 = 4;

/// A class object registered in this process for a context.
pub fn local_class(clsid: &Guid, ctx: u32) -> Option<u32> {
    LOCAL.with(|l| l.iter().find(|e| e.1 == *clsid && (e.3 & ctx != 0 || ctx & CLSCTX_LOCAL_SERVER != 0)).map(|e| e.2))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoRegisterClassObject(clsid: *const Guid, unk: u32, ctx: u32, flags: u32, cookie: *mut u32) -> u32 {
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
pub fn server_class(clsid: &Guid, iid: &Guid) -> Res<u32> {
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
    let mut si = [0u8; 68];
    si[0] = 68;
    let mut pi = [0u32; 4];
    if unsafe { CreateProcessW(core::ptr::null(), line.as_mut_ptr(), 0, 0, 0, 0, 0, core::ptr::null(), si.as_ptr(), pi.as_mut_ptr()) } == 0 {
        return Err(CO_E_SERVER_EXEC_FAILURE);
    }
    unsafe { CloseHandle(pi[1]) };
    let mut result = Err(CO_E_SERVER_EXEC_FAILURE);
    // Up to two minutes, as Windows waits.
    for _ in 0..2400 {
        if let Some(e) = find_entry(KIND_CLASS, clsid) {
            result = entry_object(&e, iid);
            break;
        }
        if unsafe { WaitForSingleObject(pi[0], 0) } == 0 {
            break;
        }
        pump();
        unsafe { Sleep(50) };
    }
    unsafe { CloseHandle(pi[0]) };
    result
}

// ---- The running object table (RegisterActiveObject) ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterActiveObject(unk: u32, clsid: *const Guid, flags: u32, cookie: *mut u32) -> u32 {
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
pub unsafe extern "stdcall" fn RevokeActiveObject(cookie: u32, _res: u32) -> u32 {
    match remove_entry(KIND_RUNNING, cookie) {
        Some(oid) => {
            unsafe { crate::stub::release(oid, 1) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetActiveObject(clsid: *const Guid, _res: u32, out: *mut u32) -> u32 {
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
pub fn share_moniker(unk: u32, key: &Guid, time: u64) -> Option<u32> {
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
pub fn shared_object(key: &Guid) -> Option<u32> {
    entry_object(&find_entry(KIND_MONIKER, key)?, &IID_IUNKNOWN).ok()
}

/// The CLSCTX a class context asks for in another process.
pub fn wants_local(ctx: u32) -> bool {
    ctx & CLSCTX_LOCAL_SERVER != 0
}

pub fn wants_inproc(ctx: u32) -> bool {
    ctx & (CLSCTX_INPROC_SERVER | 2) != 0
}
