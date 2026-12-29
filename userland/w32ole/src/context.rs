//! CoInitializeEx and what follows from it: the apartments threads say
//! they are in, their contexts (CoGetObjectContext, CoGetContextToken),
//! and the free-threaded marshaler.
//!
//! A thread's is kept in its TEB (ReservedForOle). What one apartment
//! gets of another's objects are proxies: inproc.rs.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::{Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::{E_NOINTERFACE, E_NOTIMPL, E_POINTER, GetCurrentThreadId, PTR, S_FALSE, S_OK, at, call_method, thunk};

const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
const CO_E_NOTINITIALIZED: u32 = 0x8004_01f0;
const RPC_S_CALLPENDING: u32 = 0x8001_0115;

const COINIT_APARTMENTTHREADED: u32 = 2;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.WaitForMultipleObjectsEx"]
    fn WaitForMultipleObjectsEx(n: u32, h: *const usize, all: i32, ms: u32, alertable: i32) -> u32;
    #[link_name = "W32KERN.GetTickCount"]
    fn GetTickCount() -> u32;
    #[link_name = "W32USER.MsgWaitForMultipleObjectsEx"]
    fn MsgWaitForMultipleObjectsEx(n: u32, h: *const usize, ms: u32, mask: u32, flags: u32) -> u32;
    #[link_name = "W32USER.PeekMessageW"]
    fn PeekMessageW(msg: *mut Msg, hwnd: u32, a: u32, b: u32, remove: u32) -> i32;
    #[link_name = "W32USER.DispatchMessageW"]
    fn DispatchMessageW(msg: *const Msg) -> usize;
    #[link_name = "W32USER.PostQuitMessage"]
    fn PostQuitMessage(code: i32);
}

/// MSG.
#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: usize,
    message: u32,
    w: usize,
    l: usize,
    time: u32,
    pt: [i32; 2],
}

/// An apartment's context object, and an IObjContext, IComThreadingInfo
/// and IContextCallback of it. It lives as long as the process: tokens
/// are its address.
#[repr(C)]
pub struct Context {
    object: *const usize,
    threading: *const usize,
    callback: *const usize,
    /// APTTYPE: an STA 0, the MTA 1, the first STA 3.
    kind: u32,
    /// An STA's window for calls from other apartments, once one is
    /// needed, and whether its thread has left it.
    window: AtomicU32,
    gone: AtomicU32,
}

/// What a thread's ReservedForOle points to. (Windows' has more, which
/// some programs look at: there are zeros for it.)
#[repr(C)]
struct Thread {
    single: bool,
    count: u32,
    context: *const Context,
    rest: [u32; 64],
}

const TEB_OLE: usize = at(0xf80, 0x1758);

fn slot() -> *mut *mut Thread {
    let teb: usize;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {}, fs:[0x18]", out(reg) teb, options(nostack, readonly, preserves_flags))
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, readonly, preserves_flags))
    };
    (teb + TEB_OLE) as *mut *mut Thread
}

/// This thread's, if it is in an apartment.
fn thread() -> Option<&'static mut Thread> {
    unsafe { (*slot()).as_mut() }.filter(|t| t.count > 0)
}

/// Threads in the multi-threaded apartment, its context, and whether
/// there was an STA yet.
static MTA: AtomicU32 = AtomicU32::new(0);
static MTA_CONTEXT: AtomicU32 = AtomicU32::new(0);
static FIRST_STA: AtomicU32 = AtomicU32::new(0);

fn new_context(kind: u32) -> *const Context {
    Box::leak(Box::new(Context { object: OBJECT.ptr(), threading: THREADING.ptr(), callback: CALLBACK.ptr(), kind, window: AtomicU32::new(0), gone: AtomicU32::new(0) }))
}

pub fn mta_context() -> *const Context {
    let have = MTA_CONTEXT.load(Ordering::Acquire);
    if have != 0 {
        return have as usize as *const Context;
    }
    let new = new_context(1) as u32;
    MTA_CONTEXT.compare_exchange(0, new, Ordering::AcqRel, Ordering::Acquire).map_or_else(|old| old, |_| new) as usize as *const Context
}

fn enter(single: bool) -> u32 {
    crate::msftw::write_stdole_files();
    if let Some(t) = thread() {
        if t.single != single {
            return RPC_E_CHANGED_MODE;
        }
        t.count += 1;
        return S_FALSE;
    }
    let context = if single {
        new_context(if FIRST_STA.swap(1, Ordering::AcqRel) == 0 { 3 } else { 0 })
    } else {
        MTA.fetch_add(1, Ordering::AcqRel);
        mta_context()
    };
    unsafe {
        let old = *slot();
        let t = Thread { single, count: 1, context, rest: [0; 64] };
        if old.is_null() {
            *slot() = Box::into_raw(Box::new(t));
        } else {
            *old = t;
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInitialize(_res: usize) -> u32 {
    enter(true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInitializeEx(_res: usize, model: u32) -> u32 {
    enter(model & COINIT_APARTMENTTHREADED != 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoUninitialize() {
    if let Some(t) = thread() {
        t.count -= 1;
        if t.count == 0 && !t.single {
            MTA.fetch_sub(1, Ordering::AcqRel);
        }
        if t.count == 0 && t.single {
            unsafe { &*t.context }.gone.store(1, Ordering::Release);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleInitialize(_res: usize) -> u32 {
    enter(true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleUninitialize() {
    CoUninitialize();
}

/// Whether the thread is in the multi-threaded apartment (one that has
/// not called CoInitialize is too, if there is one).
pub fn in_mta() -> bool {
    match thread() {
        Some(t) => !t.single,
        None => MTA.load(Ordering::Acquire) > 0,
    }
}

/// The context the thread is in (null for none): which apartment it is.
pub fn here() -> *const Context {
    current().unwrap_or(core::ptr::null())
}

/// The thread's context if it is a single-threaded apartment, ready for
/// calls from other threads.
pub fn sta() -> Option<*const Context> {
    let t = thread().filter(|t| t.single)?;
    let c = unsafe { &*t.context };
    if c.window.load(Ordering::Acquire) == 0 {
        c.window.store(crate::rpc::own_window().ok()?, Ordering::Release);
    }
    Some(t.context)
}

/// The thread's apartment, ready for calls from others: the STA, or the
/// MTA; none for a thread in no apartment.
pub fn apartment() -> Option<*const Context> {
    if in_mta() { Some(mta_context()) } else { sta() }
}

/// Whether it is the multi-threaded apartment's.
pub fn is_mta(c: *const Context) -> bool {
    unsafe { (*c).kind == 1 }
}

/// The window of an STA, while its thread is in it.
pub fn window_of(c: *const Context) -> Option<u32> {
    let c = unsafe { &*c };
    let w = c.window.load(Ordering::Acquire);
    (w != 0 && c.gone.load(Ordering::Acquire) == 0).then_some(w)
}

/// The thread's context: its own, or the MTA's if there is an MTA.
fn current() -> Option<*const Context> {
    match thread() {
        Some(t) => Some(t.context),
        None => (MTA.load(Ordering::Acquire) > 0).then(mta_context),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetContextToken(token: *mut usize) -> u32 {
    if token.is_null() {
        return E_POINTER;
    }
    let Some(c) = current() else { return CO_E_NOTINITIALIZED };
    sta();
    unsafe { *token = c as usize };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetObjectContext(iid: *const Guid, out: *mut usize) -> u32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    sta();
    match current() {
        Some(c) => unsafe { query(c as usize, iid, out) },
        None => CO_E_NOTINITIALIZED,
    }
}

/// A pointer's context: its vtable says which of the three it is.
unsafe fn base(p: usize) -> usize {
    let v = unsafe { *(p as *const *const usize) };
    if v == THREADING.ptr() {
        p - PTR
    } else if v == CALLBACK.ptr() {
        p - 2 * PTR
    } else {
        p
    }
}

/// IContext, IObjContext, IComThreadingInfo, IContextCallback
const IID_ICONTEXT: Guid = Guid::ole(0x1c0);
const IID_IOBJCONTEXT: Guid = Guid::ole(0x1c6);
const IID_ICOMTHREADINGINFO: Guid = Guid::ole(0x1ce);
const IID_ICONTEXTCALLBACK: Guid = Guid::ole(0x1da);

unsafe extern "stdcall" fn query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let (b, g) = (base(p), *iid);
        *out = if g == IID_IUNKNOWN || g == IID_ICONTEXT || g == IID_IOBJCONTEXT {
            b
        } else if g == IID_ICOMTHREADINGINFO {
            b + PTR
        } else if g == IID_ICONTEXTCALLBACK {
            b + 2 * PTR
        } else {
            *out = 0;
            return E_NOINTERFACE;
        };
    }
    S_OK
}

extern "stdcall" fn one(_p: usize) -> u32 {
    1
}

/// IContext's properties: there are none.
extern "stdcall" fn no2(_p: usize, _a: usize) -> u32 {
    E_NOTIMPL
}

unsafe extern "stdcall" fn set_property(_p: usize, _g: usize, _flags: u32, _unk: usize) -> u32 {
    E_NOTIMPL
}

unsafe extern "stdcall" fn get_property(_p: usize, _g: usize, flags: *mut u32, unk: *mut usize) -> u32 {
    unsafe {
        if !flags.is_null() {
            *flags = 0;
        }
        if !unk.is_null() {
            *unk = 0;
        }
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn apartment_type(p: usize, out: *mut u32) -> u32 {
    unsafe { *out = (*(base(p) as *const Context)).kind };
    S_OK
}

/// THDTYPE: an STA's thread handles messages while it waits (1).
unsafe extern "stdcall" fn thread_type(p: usize, out: *mut u32) -> u32 {
    unsafe { *out = ((*(base(p) as *const Context)).kind != 1) as u32 };
    S_OK
}

unsafe extern "stdcall" fn logical_thread(_p: usize, out: *mut Guid) -> u32 {
    unsafe { CoGetCurrentLogicalThreadId(out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetCurrentLogicalThreadId(out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let mut g = Guid::ole(0);
    g.d1 = unsafe { GetCurrentThreadId() };
    unsafe { *out = g };
    S_OK
}

/// IContextCallback::ContextCallback(function, its data, ...): called in
/// the context, on an STA's own thread.
unsafe extern "stdcall" fn context_callback(p: usize, f: usize, data: usize, _iid: usize, _method: u32, _unk: usize) -> u32 {
    let c = unsafe { base(p) } as *const Context;
    if unsafe { (*c).kind } != 1 && c != here() {
        return crate::inproc::call_in(c, f, data);
    }
    let f: unsafe extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(f) };
    unsafe { f(data) }
}

thunk!(__cx_query, query, 3);
thunk!(__cx_one, one, 1);
thunk!(__cx_no2, no2, 2);
thunk!(__cx_set_property, set_property, 4);
thunk!(__cx_get_property, get_property, 4);
thunk!(__cx_apartment_type, apartment_type, 2);
thunk!(__cx_thread_type, thread_type, 2);
thunk!(__cx_logical_thread, logical_thread, 2);
thunk!(__cx_callback, context_callback, 6);

static OBJECT: Vtbl<14> = Vtbl([
    __cx_query,
    __cx_one,
    __cx_one,
    __cx_set_property,
    __cx_no2,
    __cx_get_property,
    __cx_no2,
    // IObjContext's reserved methods
    __cx_one,
    __cx_one,
    __cx_one,
    __cx_one,
    __cx_one,
    __cx_one,
    __cx_one,
]);
static THREADING: Vtbl<7> = Vtbl([__cx_query, __cx_one, __cx_one, __cx_apartment_type, __cx_thread_type, __cx_logical_thread, __cx_no2]);
static CALLBACK: Vtbl<4> = Vtbl([__cx_query, __cx_one, __cx_one, __cx_callback]);

// ---- Waiting ----

/// CoWaitForMultipleHandles: an STA's thread handles COM's messages
/// meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoWaitForMultipleHandles(flags: u32, ms: u32, n: u32, h: *const usize, index: *mut u32) -> u32 {
    unsafe { wait_for_handles(thread().is_some_and(|t| t.single), flags, ms, n, h, index) }
}

/// The same; `serve`: handle COM's messages.
pub unsafe fn wait_for_handles(serve: bool, flags: u32, ms: u32, n: u32, h: *const usize, index: *mut u32) -> u32 {
    const TIMEOUT: u32 = 258;
    const WM_QUIT: u32 = 0x12;
    let (all, alertable) = ((flags & 1) as i32, (flags >> 1 & 1) as i32);
    let give = |r: u32| {
        if r == TIMEOUT {
            return RPC_S_CALLPENDING;
        }
        if r == u32::MAX {
            return 0x8007_0006; // E_HANDLE
        }
        if !index.is_null() {
            unsafe { *index = r };
        }
        S_OK
    };
    if !serve {
        return give(unsafe { WaitForMultipleObjectsEx(n, h, all, ms, alertable) });
    }
    // Not any message: calls from other apartments (sent, and the posts to
    // COM's window), DDE's and WM_PAINT. .NET waits for its locks this way,
    // and WPF does not expect its posted work to run in one.
    let com = crate::rpc::apartment_window();
    let start = unsafe { GetTickCount() };
    let mut quit = None;
    let r = loop {
        let mut m = Msg::default();
        // (Looking answers the messages sent, too.)
        for (wnd, lo, hi) in [(com, 0, 0), (0, 0x3e0, 0x3e8), (0, 0xf, 0xf)] {
            if (wnd != 0 || lo != 0) && unsafe { PeekMessageW(&mut m, wnd, lo, hi, 1) } != 0 {
                if m.message == WM_QUIT {
                    // (Whatever was asked for.) For the program's own loop.
                    quit = Some(m.w as i32);
                } else {
                    unsafe { DispatchMessageW(&m) };
                }
            }
        }
        let gone = unsafe { GetTickCount() }.wrapping_sub(start);
        let left = if ms == u32::MAX { ms } else { ms.saturating_sub(gone) };
        // QS_SENDMESSAGE; MWMO_WAITALL, ALERTABLE
        let r = unsafe { MsgWaitForMultipleObjectsEx(n, h, left.min(50), 0x40, (all | alertable << 1) as u32) };
        if r != n && (r != TIMEOUT || left <= 50) {
            break r;
        }
    };
    if let Some(code) = quit {
        unsafe { PostQuitMessage(code) };
    }
    give(r)
}

// ---- The free-threaded marshaler ----

/// The object CoCreateFreeThreadedMarshaler makes, part of another one:
/// an object that has it may be called from any thread, as all may here.
/// Its IMarshal says so (Windows' class for it); CoMarshalInterface
/// writes such an object as any other.
#[repr(C)]
struct Free {
    own: *const usize,
    marshal: *const usize,
    refs: AtomicU32,
    outer: usize,
}

const IID_IMARSHAL: Guid = Guid::ole(3);
const CLSID_INPROC_FREE_MARSHALER: Guid = Guid::ole(0x33a);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateFreeThreadedMarshaler(outer: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let f = Box::new(Free { own: FREE.ptr(), marshal: MARSHAL.ptr(), refs: AtomicU32::new(1), outer });
    unsafe { *out = Box::into_raw(f) as usize };
    S_OK
}

unsafe extern "stdcall" fn free_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let f = p as *const Free;
        if *iid == IID_IUNKNOWN {
            *out = p;
            free_add_ref(p);
        } else if *iid == IID_IMARSHAL {
            *out = p + 4;
            // The reference is the outer object's.
            if (*f).outer != 0 { call_method((*f).outer, 1, &[]) } else { free_add_ref(p) };
        } else {
            *out = 0;
            return E_NOINTERFACE;
        }
    }
    S_OK
}

unsafe extern "stdcall" fn free_add_ref(p: usize) -> u32 {
    unsafe { (*(p as *const Free)).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "stdcall" fn free_release(p: usize) -> u32 {
    unsafe {
        let n = (*(p as *const Free)).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if n == 0 {
            drop(Box::from_raw(p as *mut Free));
        }
        n
    }
}

/// The whole object's unknown of an IMarshal here.
unsafe fn whole(p: usize) -> usize {
    unsafe {
        let f = (p - 4) as *const Free;
        if (*f).outer != 0 { (*f).outer } else { p - 4 }
    }
}

unsafe extern "stdcall" fn marshal_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe { call_method(whole(p), 0, &[iid as usize, out as usize]) }
}

unsafe extern "stdcall" fn marshal_add_ref(p: usize) -> u32 {
    unsafe { call_method(whole(p), 1, &[]) }
}

unsafe extern "stdcall" fn marshal_release(p: usize) -> u32 {
    unsafe { call_method(whole(p), 2, &[]) }
}

unsafe extern "stdcall" fn marshal_class(_p: usize, _iid: usize, _pv: usize, _ctx: u32, _pvctx: usize, _flags: u32, out: *mut Guid) -> u32 {
    unsafe { *out = CLSID_INPROC_FREE_MARSHALER };
    S_OK
}

/// (A standard reference's size, with room to spare.)
unsafe extern "stdcall" fn marshal_size(_p: usize, _iid: usize, _pv: usize, _ctx: u32, _pvctx: usize, _flags: u32, out: *mut u32) -> u32 {
    unsafe { *out = 64 };
    S_OK
}

unsafe extern "stdcall" fn marshal_write(_p: usize, stm: usize, iid: *const Guid, pv: usize, ctx: u32, pvctx: usize, flags: u32) -> u32 {
    unsafe { crate::ole2::CoMarshalInterface(stm, iid, pv, ctx, pvctx, flags) }
}

unsafe extern "stdcall" fn marshal_read(_p: usize, stm: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe { crate::ole2::CoUnmarshalInterface(stm, iid, out) }
}

thunk!(__ftm_query, free_query, 3);
thunk!(__ftm_add_ref, free_add_ref, 1);
thunk!(__ftm_release, free_release, 1);
thunk!(__ftm_m_query, marshal_query, 3);
thunk!(__ftm_m_add_ref, marshal_add_ref, 1);
thunk!(__ftm_m_release, marshal_release, 1);
thunk!(__ftm_class, marshal_class, 7);
thunk!(__ftm_size, marshal_size, 7);
thunk!(__ftm_write, marshal_write, 7);
thunk!(__ftm_read, marshal_read, 4);

static FREE: Vtbl<3> = Vtbl([__ftm_query, __ftm_add_ref, __ftm_release]);
static MARSHAL: Vtbl<9> = Vtbl([__ftm_m_query, __ftm_m_add_ref, __ftm_m_release, __ftm_class, __ftm_size, __ftm_write, __ftm_read, __cx_no2, __cx_no2]);
