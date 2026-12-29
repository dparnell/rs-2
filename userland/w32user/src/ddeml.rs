//! DDEML (DdeInitialize, DdeNameService, DdeConnect,
//! DdeClientTransaction, DdePostAdvise, string and data handles...).
//!
//! Between the DDEML instances of this process a client's transaction
//! calls the server instance's callback directly and gives the result
//! back, as Windows' DDEML would after its WM_DDE_* exchange;
//! asynchronous transactions (TIMEOUT_ASYNC) are done at once and
//! completed with XTYP_XACT_COMPLETE before they return, unless the
//! server's callbacks are held (below).
//!
//! With anyone else DDEML speaks the WM_DDE_* messages, which dde.rs
//! carries to other processes: Win32 DDEML or DDE-message programs,
//! Windows tasks (WIN16's DDEML too). Each instance has a hidden window
//! (class RS2DDEML) that answers WM_DDE_INITIATE for its services and is
//! its client conversations' window; each server conversation has a
//! window of its own. DdeConnect asks this process's instances first,
//! then broadcasts WM_DDE_INITIATE. A synchronous transaction runs the
//! thread's messages until its answer comes (or the timeout);
//! TIMEOUT_ASYNC ones complete with XTYP_XACT_COMPLETE when it does.
//!
//! String handles (HSZ) are this process's: one per name (case does not
//! matter), counted; the messages carry global atoms of their names.
//! Data handles (HDDEDATA) are blocks of this process; one made with
//! HDATA_APPOWNED stays until DdeFreeDataHandle, others are freed once
//! given to DDEML (a callback's result, a poke's or execute's data).
//!
//! Held callbacks (DdeEnableCallback, CBR_BLOCK) keep what would call a
//! conversation's callback until it is enabled again; DdeAbandonTransaction
//! forgets asynchronous transactions. Registrations and monitors reach
//! every process's DDEML instances, WIN16's and PMDDEML's too, through a
//! shared instance list and DDEML's own messages (the "Monitors" section
//! below; docs/WIN32.md).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::dde::{self, WM_DDE_ACK, WM_DDE_ADVISE, WM_DDE_DATA, WM_DDE_EXECUTE, WM_DDE_INITIATE, WM_DDE_POKE, WM_DDE_REQUEST, WM_DDE_TERMINATE, WM_DDE_UNADVISE};
use crate::user2::{FreeDDElParam, PackDDElParam};

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(t: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.721"]
    fn WinDeleteAtom(t: u32, a: u32) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(t: u32, a: u32, buf: *mut u8, cch: u32) -> u32;
}

fn rd(p: usize, o: u32) -> u32 {
    crate::rd32(p, o as usize)
}

fn wr(p: usize, o: u32, v: u32) {
    crate::wr32(p, o as usize, v)
}

const XTYPF_NODATA: u32 = 0x0004;
const XTYPF_ACKREQ: u32 = 0x0008;
const XTYP_ADVDATA: u32 = 0x4010;
const XTYP_ADVREQ: u32 = 0x2022;
const XTYP_ADVSTART: u32 = 0x1030;
const XTYP_ADVSTOP: u32 = 0x8040;
const XTYP_EXECUTE: u32 = 0x4050;
const XTYP_CONNECT: u32 = 0x1062;
const XTYP_CONNECT_CONFIRM: u32 = 0x8072;
const XTYP_XACT_COMPLETE: u32 = 0x8080;
const XTYP_POKE: u32 = 0x4090;
const XTYP_REGISTER: u32 = 0x80a2;
const XTYP_REQUEST: u32 = 0x20b0;
const XTYP_DISCONNECT: u32 = 0x80c2;
const XTYP_UNREGISTER: u32 = 0x80d2;
const XTYP_WILDCONNECT: u32 = 0x20e2;
const XTYP_MASK: u32 = 0x00f0;

const DMLERR_NO_ERROR: u32 = 0;
const DMLERR_ADVACKTIMEOUT: u32 = 0x4000;
const DMLERR_DATAACKTIMEOUT: u32 = 0x4002;
const DMLERR_DLL_NOT_INITIALIZED: u32 = 0x4003;
const DMLERR_EXECACKTIMEOUT: u32 = 0x4005;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_NOTPROCESSED: u32 = 0x4009;
const DMLERR_NO_CONV_ESTABLISHED: u32 = 0x400a;
const DMLERR_POKEACKTIMEOUT: u32 = 0x400b;
const DMLERR_POSTMSG_FAILED: u32 = 0x400c;
const DMLERR_UNADVACKTIMEOUT: u32 = 0x4010;
const TIMEOUT_ASYNC: u32 = 0xffff_ffff;

const DDE_FACK: u32 = 0x8000;
const CBR_BLOCK: u32 = 0xffff_ffff;
const HDATA_APPOWNED: u32 = 1;

const CBF_FAIL_CONNECTIONS: u32 = 0x2000;
const CBF_FAIL_ADVISES: u32 = 0x4000;
const CBF_FAIL_EXECUTES: u32 = 0x8000;
const CBF_FAIL_POKES: u32 = 0x10000;
const CBF_FAIL_REQUESTS: u32 = 0x20000;
const CBF_SKIP_CONNECT_CONFIRMS: u32 = 0x40000;
const CBF_SKIP_REGISTRATIONS: u32 = 0x80000;
const CBF_SKIP_UNREGISTRATIONS: u32 = 0x100000;
const CBF_SKIP_DISCONNECTS: u32 = 0x200000;
const APPCMD_CLIENTONLY: u32 = 0x10;
const APPCMD_FILTERINITS: u32 = 0x20;

/// A DDEML instance.
struct Inst {
    id: u32,
    callback: usize,
    flags: u32,
    wide: bool,
    services: Vec<u32>,
    /// DNS_FILTERON (4, the default): only registered services connect.
    filter: bool,
    last_error: u32,
    /// The window that answers WM_DDE_INITIATE and has the instance's
    /// client conversations with other processes.
    wnd: u16,
    /// DdeEnableCallback(inst, 0, EC_DISABLE): its conversations (and
    /// those it makes) hold their callbacks.
    blocked: bool,
}

/// One side of a conversation.
struct Conv {
    h: u32,
    inst: u32,
    partner: u32,
    service: u32,
    topic: u32,
    client: bool,
    connected: bool,
    user: usize,
    list: u32,
    /// A client's advise links: (item, format, flags); a server's in a
    /// conversation with another process (its items' handles kept).
    links: Vec<(u32, u32, u32)>,
    ctx: [u8; CC],
    /// A conversation in WM_DDE_* messages (with another process).
    remote: Option<Remote>,
    /// Callbacks held: 0 no, 1 yes (EC_DISABLE, a callback's CBR_BLOCK),
    /// 2 for one more (EC_ENABLEONE).
    blocked: u8,
    /// What waits meanwhile.
    queue: VecDeque<Held>,
}

/// Something a conversation's callback is to see once enabled.
enum Held {
    /// A WM_DDE_* message (message, lParam).
    Msg(u32, usize),
    /// A transaction of this process's client conversation `client` (the
    /// server's side is held): item, format, type, data, its ID (0:
    /// synchronous, its caller waiting).
    Xact { client: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>, id: u32 },
    /// An advise link's XTYP_ADVREQ (a server's): item, format, flags.
    AdvReq(u32, u32, u32),
    /// XTYP_ADVDATA (a client's): item, format, the data.
    AdvData(u32, u32, Option<Vec<u8>>),
    /// XTYP_XACT_COMPLETE (a client's): format, item, the data, ID,
    /// status.
    Complete(u32, u32, u32, u32, u32),
}

/// A conversation in messages: our window, the partner's, the client's
/// transactions waiting for their answers (in order).
struct Remote {
    wnd: u16,
    partner: u32,
    xacts: Vec<Xact>,
    /// We posted WM_DDE_TERMINATE.
    ended: bool,
}

struct Xact {
    /// XTYP_ type (with its flags).
    ty: u32,
    item: u32,
    fmt: u32,
    id: u32,
    asynchronous: bool,
    /// Our block, freed if the server refuses it.
    mem: u32,
    done: bool,
    /// Its result (a data handle, 1) and DDEACK status.
    result: u32,
    status: u32,
    /// Its synchronous caller stopped waiting.
    abandoned: bool,
}

/// String handles: (name, count).
struct Str {
    name: Vec<u8>,
    refs: u32,
}

/// A data block: bytes, its item and format, app-owned.
struct Data {
    bytes: Vec<u8>,
    item: u32,
    fmt: u32,
    owned: bool,
}

struct State {
    insts: Vec<Inst>,
    convs: Vec<Option<Conv>>,
    strs: Vec<Option<Str>>,
    data: Vec<Option<Data>>,
    lists: Vec<Option<Vec<u32>>>,
    next_inst: u32,
    next_xact: u32,
    /// A WM_DDE_INITIATE being broadcast: (instance, its window, the
    /// list, all servers or one, the conversations made).
    connecting: Option<(u32, u16, u32, bool, Vec<u32>)>,
}

static S: crate::Global<State> = crate::Global::new(State { insts: Vec::new(), convs: Vec::new(), strs: Vec::new(), data: Vec::new(), lists: Vec::new(), next_inst: 1, next_xact: 1, connecting: None });

fn st() -> &'static mut State {
    S.get()
}

const HSZ_BASE: u32 = 0xc000;
/// CONVCONTEXT's size (cb, wFlags, wCountryID, iCodePage, dwLangID,
/// dwSecurity, SECURITY_QUALITY_OF_SERVICE).
const CC: usize = 36;
const HCONV_BASE: u32 = 0x00e6_0001;
const HDATA_BASE: u32 = 0x00e7_0001;
const HLIST_BASE: u32 = 0x00e5_0001;

fn inst(id: u32) -> Option<&'static mut Inst> {
    st().insts.iter_mut().find(|i| i.id == id)
}

fn set_error(id: u32, e: u32) {
    if let Some(i) = inst(id) {
        i.last_error = e;
    }
    if e != 0 {
        monitor_error(e);
    }
}

fn conv(h: u32) -> Option<&'static mut Conv> {
    st().convs.get_mut(h.checked_sub(HCONV_BASE)? as usize)?.as_mut()
}

fn slot<T>(v: &mut Vec<Option<T>>, x: T) -> usize {
    match v.iter().position(|e| e.is_none()) {
        Some(i) => {
            v[i] = Some(x);
            i
        }
        None => {
            v.push(Some(x));
            v.len() - 1
        }
    }
}

/// The 8-argument DDE callback.
fn callback(i: u32, ty: u32, fmt: u32, hconv: u32, a: u32, b: u32, data: u32, d1: usize, d2: usize) -> u32 {
    let Some(x) = inst(i) else { return 0 };
    if x.callback == 0 {
        return 0;
    }
    let fl = x.flags;
    let r = crate::call_n(x.callback as usize, &[ty as usize, fmt as usize, hconv as usize, a as usize, b as usize, data as usize, d1, d2]);
    // (Registrations are told once, by the instance that registers.)
    if !is_monitor(fl) && ty != XTYP_REGISTER && ty != XTYP_UNREGISTER {
        monitor_callback(ty, fmt, hconv, a, b, data, d1, d2, r);
    }
    r as u32
}

// ---- Instances ----

/// DdeInitialize(A/W)(&idInst, callback, afCmd, 0): a new instance (or
/// the flags of one, when idInst is set).
fn initialize(p: usize, f: usize, cmd: u32, wide: bool) -> u32 {
    if p == 0 {
        return DMLERR_INVALIDPARAMETER;
    }
    let id = rd(p, 0);
    if id != 0 {
        return match inst(id) {
            Some(i) => {
                i.flags = cmd;
                register_inst(id);
                DMLERR_NO_ERROR
            }
            None => DMLERR_INVALIDPARAMETER,
        };
    }
    let w = make_window();
    let s = st();
    let id = s.next_inst;
    s.next_inst += 1;
    s.insts.push(Inst { id, callback: f, flags: cmd, wide, services: Vec::new(), filter: true, last_error: 0, wnd: w, blocked: false });
    register_inst(id);
    wr(p, 0, id);
    DMLERR_NO_ERROR
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeInitializeA(p: usize, f: usize, cmd: u32, _r: u32) -> u32 {
    initialize(p, f, cmd, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeInitializeW(p: usize, f: usize, cmd: u32, _r: u32) -> u32 {
    initialize(p, f, cmd, true)
}

/// DdeUninitialize: its conversations end and its services go.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeUninitialize(id: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    let mine: Vec<u32> = st().convs.iter().flatten().filter(|c| c.inst == id).map(|c| c.h).collect();
    for h in mine {
        disconnect(h, true);
        if let Some(r) = conv(h).and_then(|c| c.remote.take())
            && !c_is_inst_window(r.wnd)
        {
            crate::user32::DestroyWindow(r.wnd as u32);
        }
        st().convs[(h - HCONV_BASE) as usize] = None;
    }
    let services = inst(id).map(|i| i.services.clone()).unwrap_or_default();
    for svc in services {
        announce(id, XTYP_UNREGISTER, svc);
    }
    if let Some(w) = inst(id).map(|i| i.wnd).filter(|&w| w != 0) {
        unregister_inst(w);
        pm_hooks(id, false, HOOKED.get());
        crate::user32::DestroyWindow(w as u32);
    }
    st().insts.retain(|i| i.id != id);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeGetLastError(id: u32) -> u32 {
    match inst(id) {
        Some(i) => core::mem::take(&mut i.last_error),
        None => DMLERR_DLL_NOT_INITIALIZED,
    }
}

// ---- String handles ----

fn find_str(name: &[u8]) -> Option<usize> {
    st().strs.iter().position(|s| s.as_ref().is_some_and(|s| s.name.eq_ignore_ascii_case(name)))
}

fn str_of(h: u32) -> Option<&'static mut Str> {
    st().strs.get_mut(h.checked_sub(HSZ_BASE)? as usize)?.as_mut()
}

fn make_str(name: Vec<u8>) -> u32 {
    if name.is_empty() {
        return 0;
    }
    let i = match find_str(&name) {
        Some(i) => {
            st().strs[i].as_mut().unwrap().refs += 1;
            i
        }
        None => slot(&mut st().strs, Str { name, refs: 1 }),
    };
    HSZ_BASE + i as u32
}

/// DdeCreateStringHandle(A/W)(inst, string, codepage).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeCreateStringHandleA(id: u32, s: usize, _cp: i32) -> usize {
    if inst(id).is_none() || s == 0 {
        return 0;
    }
    let h = make_str(unsafe { crate::cstr(s as *const u8) }.to_vec());
    monitor_hsz(MH_CREATE, h);
    crate::handle(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeCreateStringHandleW(id: u32, s: usize, _cp: i32) -> usize {
    if inst(id).is_none() || s == 0 {
        return 0;
    }
    let h = make_str(crate::narrow(unsafe { crate::wstr(s as *const u16) }));
    monitor_hsz(MH_CREATE, h);
    crate::handle(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeFreeStringHandle(id: u32, h: u32) -> i32 {
    // (DDEML's own handles go with id 0: not the program's.)
    if id != 0 && str_of(h).is_some() {
        monitor_hsz(MH_DELETE, h);
    }
    let Some(s) = str_of(h) else { return 0 };
    s.refs -= 1;
    if s.refs == 0 {
        st().strs[(h - HSZ_BASE) as usize] = None;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeKeepStringHandle(id: u32, h: u32) -> i32 {
    match str_of(h) {
        Some(s) => {
            s.refs += 1;
            if id != 0 {
                monitor_hsz(MH_KEEP, h);
            }
            1
        }
        None => 0,
    }
}

/// DdeQueryString(A/W)(inst, hsz, buffer, max, codepage): the length
/// (without the NUL); with no buffer, just the length.
fn query_string(h: u32, buf: usize, max: u32, wide: bool) -> u32 {
    let Some(s) = str_of(h) else { return 0 };
    let n = s.name.len() as u32;
    if buf == 0 {
        return n;
    }
    if wide {
        crate::copy_out_w(&crate::to_wide(&s.name), buf as *mut u16, max as i32) as u32
    } else {
        crate::copy_out(&s.name, buf as *mut u8, max as i32) as u32
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryStringA(_id: u32, h: u32, buf: usize, max: u32, _cp: i32) -> u32 {
    query_string(h, buf, max, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryStringW(_id: u32, h: u32, buf: usize, max: u32, _cp: i32) -> u32 {
    query_string(h, buf, max, true)
}

/// DdeCmpStringHandles: 0 for the same name (one handle per name), else
/// as the handles order.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeCmpStringHandles(a: u32, b: u32) -> i32 {
    match a.cmp(&b) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

// ---- Data handles ----

fn data(h: u32) -> Option<&'static mut Data> {
    st().data.get_mut(h.checked_sub(HDATA_BASE)? as usize)?.as_mut()
}

fn new_data(bytes: Vec<u8>, item: u32, fmt: u32, owned: bool) -> u32 {
    HDATA_BASE + slot(&mut st().data, Data { bytes, item, fmt, owned }) as u32
}

fn free_data(h: u32) {
    if let Some(i) = h.checked_sub(HDATA_BASE).map(|i| i as usize)
        && let Some(e) = st().data.get_mut(i)
    {
        *e = None;
    }
}

/// A data handle DDEML was given: its bytes, the handle freed unless the
/// application owns it.
fn take_data(h: u32) -> Option<(Vec<u8>, u32, u32)> {
    let d = data(h)?;
    let r = (d.bytes.clone(), d.item, d.fmt);
    if !d.owned {
        free_data(h);
    }
    Some(r)
}

/// DdeCreateDataHandle(inst, src, n, offset, item, format, flags).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeCreateDataHandle(id: u32, src: *const u8, n: u32, off: u32, item: u32, fmt: u32, fl: u32) -> usize {
    if inst(id).is_none() {
        return 0;
    }
    let mut b = alloc::vec![0u8; (off + n) as usize];
    if !src.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(src, b.as_mut_ptr().add(off as usize), n as usize) };
    }
    crate::handle(new_data(b, item, fmt, fl & HDATA_APPOWNED != 0))
}

/// DdeAddData(h, src, n, offset): into the block (grown as needed).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeAddData(h: u32, src: *const u8, n: u32, off: u32) -> usize {
    let Some(d) = data(h) else { return 0 };
    let end = (off + n) as usize;
    if d.bytes.len() < end {
        d.bytes.resize(end, 0);
    }
    if !src.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(src, d.bytes.as_mut_ptr().add(off as usize), n as usize) };
    }
    crate::handle(h)
}

/// DdeGetData(h, dst, max, offset): bytes copied (with no buffer, the
/// size).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeGetData(h: u32, dst: *mut u8, max: u32, off: u32) -> u32 {
    let Some(d) = data(h) else { return 0 };
    if dst.is_null() {
        return d.bytes.len() as u32;
    }
    let from = (off as usize).min(d.bytes.len());
    let k = (d.bytes.len() - from).min(max as usize);
    unsafe { core::ptr::copy_nonoverlapping(d.bytes.as_ptr().add(from), dst, k) };
    k as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeAccessData(h: u32, size: usize) -> usize {
    let Some(d) = data(h) else { return 0 };
    if size != 0 {
        wr(size, 0, d.bytes.len() as u32);
    }
    d.bytes.as_ptr() as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeUnaccessData(h: u32) -> i32 {
    data(h).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeFreeDataHandle(h: u32) -> i32 {
    if data(h).is_none() {
        return 0;
    }
    free_data(h);
    1
}

// ---- Services ----

/// XTYP_REGISTER or XTYP_UNREGISTER to the other instances, this
/// process's and the others' (WM_DDEML_REGISTER: the receiver deletes the
/// atoms); not monitors: they see it as a callback. hsz2 is the
/// instance-specific name.
fn announce(from: u32, ty: u32, svc: u32) {
    let Some(w) = inst(from).map(|i| i.wnd) else { return };
    let spec = instance_name(svc, w);
    monitor_callback(ty, 0, 0, svc, spec, 0, 0, 0, 0);
    let skip = if ty == XTYP_REGISTER { CBF_SKIP_REGISTRATIONS } else { CBF_SKIP_UNREGISTRATIONS };
    let others: Vec<u32> = st().insts.iter().filter(|i| i.id != from && i.flags & skip == 0 && !is_monitor(i.flags)).map(|i| i.id).collect();
    for o in others {
        callback(o, ty, 0, 0, svc, spec, 0, 0, 0);
    }
    let me = crate::foreign::this_pid();
    for (pm, fl) in instances() {
        if dde::window_pid(pm) == me || is_monitor(fl) || fl & skip != 0 {
            continue;
        }
        let (a, s) = (atom_of(svc), atom_of(spec));
        let b = [a.to_le_bytes(), s.to_le_bytes()].concat();
        if !give_post(pm, WM_DDEML_REGISTER, (ty == XTYP_REGISTER) as usize, &b) {
            delete_atom(a);
            delete_atom(s);
        }
    }
    free_hsz(spec);
}

/// DdeNameService(inst, service, 0, DNS_REGISTER 1 / DNS_UNREGISTER 2
/// / DNS_FILTERON 4 / DNS_FILTEROFF 8).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeNameService(id: u32, svc: u32, _r: u32, cmd: u32) -> usize {
    let Some(i) = inst(id) else { return 0 };
    if i.flags & APPCMD_CLIENTONLY != 0 {
        i.last_error = DMLERR_INVALIDPARAMETER;
        return 0;
    }
    if cmd & 4 != 0 {
        i.filter = true;
    }
    if cmd & 8 != 0 {
        i.filter = false;
    }
    if cmd & 1 != 0 && svc != 0 {
        if !i.services.contains(&svc) {
            i.services.push(svc);
            DdeKeepStringHandle(0, svc);
            announce(id, XTYP_REGISTER, svc);
        }
    }
    if cmd & 2 != 0 {
        let gone: Vec<u32> = if svc == 0 { core::mem::take(&mut i.services) } else { i.services.iter().copied().filter(|&s| s == svc).collect() };
        if let Some(i) = inst(id) {
            i.services.retain(|s| !gone.contains(s));
        }
        for s in gone {
            announce(id, XTYP_UNREGISTER, s);
            DdeFreeStringHandle(0, s);
        }
    }
    1
}

// ---- Conversations ----

/// The servers that may take a conversation on `svc` (0: any): other
/// instances that are not client-only and, filtering, have registered it.
fn servers(client: u32, svc: u32) -> Vec<u32> {
    st().insts
        .iter()
        .filter(|i| i.id != client && i.flags & APPCMD_CLIENTONLY == 0 && i.flags & CBF_FAIL_CONNECTIONS == 0 && !is_monitor(i.flags))
        .filter(|i| svc == 0 || i.services.contains(&svc) || (!i.filter && i.flags & APPCMD_FILTERINITS == 0))
        .map(|i| i.id)
        .collect()
}

/// A conversation between `client` and `server` on (svc, topic): the
/// client's handle.
fn pair(client: u32, server: u32, svc: u32, topic: u32, cc: usize, list: u32) -> u32 {
    let mut ctx = [0u8; CC];
    if cc != 0 {
        let n = (rd(cc, 0) as usize).clamp(4, CC);
        unsafe { core::ptr::copy_nonoverlapping(cc as *const u8, ctx.as_mut_ptr(), n) };
    }
    let c = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: client, partner: 0, service: svc, topic, client: true, connected: true, user: 0, list, links: Vec::new(), ctx, remote: None, blocked: inst_blocked(client), queue: VecDeque::new() }) as u32;
    let s = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: server, partner: c, service: svc, topic, client: false, connected: true, user: 0, list: 0, links: Vec::new(), ctx, remote: None, blocked: inst_blocked(server), queue: VecDeque::new() }) as u32;
    if let Some(x) = conv(c) {
        x.h = c;
        x.partner = s;
    }
    if let Some(x) = conv(s) {
        x.h = s;
    }
    for h in [svc, topic] {
        if h != 0 {
            DdeKeepStringHandle(0, h);
        }
    }
    monitor_conv(c, true);
    if inst(server).is_some_and(|i| i.flags & CBF_SKIP_CONNECT_CONFIRMS == 0) {
        callback(server, XTYP_CONNECT_CONFIRM, 0, s, topic, svc, 0, 0, (server == client) as usize);
    }
    c
}

/// A server's services for a wildcard connect: its answer to
/// XTYP_WILDCONNECT (HSZPAIRs), else its registered services with the
/// topic asked for.
fn wild_pairs(server: u32, svc: u32, topic: u32, cc: usize, same: bool) -> Vec<(u32, u32)> {
    let h = callback(server, XTYP_WILDCONNECT, 0, 0, topic, svc, 0, cc, same as usize);
    if h != 0 && h != CBR_BLOCK {
        if let Some((b, _, _)) = take_data(h) {
            return b.chunks_exact(8).map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]), u32::from_le_bytes([c[4], c[5], c[6], c[7]]))).take_while(|p| p.0 != 0 || p.1 != 0).collect();
        }
    }
    Vec::new()
}

/// Connect `client` to the servers of (svc, topic): one (DdeConnect) or
/// all (DdeConnectList).
fn connect(client: u32, svc: u32, topic: u32, cc: usize, all: bool, list: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for server in servers(client, svc) {
        let same = server == client;
        if svc == 0 || topic == 0 {
            for (s, t) in wild_pairs(server, svc, topic, cc, same) {
                out.push(pair(client, server, s, t, cc, list));
                if !all {
                    return out;
                }
            }
            continue;
        }
        let r = callback(server, XTYP_CONNECT, 0, 0, topic, svc, 0, cc, same as usize);
        if r != 0 && r != CBR_BLOCK {
            out.push(pair(client, server, svc, topic, cc, list));
            if !all {
                return out;
            }
        }
    }
    // Then everyone else, in messages.
    out.extend(connect_remote(client, svc, topic, all, list));
    out
}

/// DdeConnect(inst, service, topic, CONVCONTEXT).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeConnect(id: u32, svc: u32, topic: u32, cc: usize) -> usize {
    if inst(id).is_none() {
        return 0;
    }
    match connect(id, svc, topic, cc, false, 0).first() {
        Some(&c) => crate::handle(c),
        None => {
            set_error(id, DMLERR_NO_CONV_ESTABLISHED);
            0
        }
    }
}

/// DdeConnectList(inst, service, topic, list to add to, CONVCONTEXT).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeConnectList(id: u32, svc: u32, topic: u32, old: u32, cc: usize) -> usize {
    if inst(id).is_none() {
        return 0;
    }
    let lh = if old != 0 && list(old).is_some() { old } else { HLIST_BASE + slot(&mut st().lists, Vec::new()) as u32 };
    let convs = connect(id, svc, topic, cc, true, lh);
    if let Some(l) = list(lh) {
        l.extend(convs);
    }
    if list(lh).is_some_and(|l| l.is_empty()) {
        set_error(id, DMLERR_NO_CONV_ESTABLISHED);
        DdeDisconnectList(lh);
        return 0;
    }
    crate::handle(lh)
}

fn list(h: u32) -> Option<&'static mut Vec<u32>> {
    st().lists.get_mut(h.checked_sub(HLIST_BASE)? as usize)?.as_mut()
}

/// DdeQueryNextServer(list, previous): the conversation after it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryNextServer(l: u32, prev: u32) -> usize {
    let Some(v) = list(l) else { return 0 };
    let live: Vec<u32> = v.iter().copied().filter(|&c| conv(c).is_some()).collect();
    if prev == 0 {
        return crate::handle(live.first().copied().unwrap_or(0));
    }
    crate::handle(live.iter().position(|&c| c == prev).and_then(|i| live.get(i + 1).copied()).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeDisconnectList(l: u32) -> i32 {
    let Some(v) = list(l) else { return 0 };
    for c in v.clone() {
        DdeDisconnect(c);
    }
    st().lists[(l - HLIST_BASE) as usize] = None;
    1
}

/// End a conversation: the partner is told (XTYP_DISCONNECT).
fn disconnect(h: u32, tell: bool) -> bool {
    let Some(c) = conv(h) else { return false };
    if !c.connected {
        return false;
    }
    if c.remote.is_some() {
        terminate(h);
        return true;
    }
    let client_side = if c.client { h } else { c.partner };
    monitor_conv(client_side, false);
    let Some(c) = conv(h) else { return false };
    c.connected = false;
    let partner = c.partner;
    if let Some(p) = conv(partner)
        && p.connected
    {
        p.connected = false;
        let pi = p.inst;
        if tell && inst(pi).is_some_and(|i| i.flags & CBF_SKIP_DISCONNECTS == 0) {
            callback(pi, XTYP_DISCONNECT, 0, partner, 0, 0, 0, 0, 0);
        }
    }
    true
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeDisconnect(h: u32) -> i32 {
    disconnect(h, true) as i32
}

/// DdeReconnect: a client conversation that ended, connected again.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeReconnect(h: u32) -> usize {
    let Some(c) = conv(h) else { return 0 };
    if c.connected {
        return crate::handle(h);
    }
    if !c.client {
        return 0;
    }
    let (i, svc, topic, links) = (c.inst, c.service, c.topic, c.links.clone());
    let Some(&n) = connect(i, svc, topic, 0, false, 0).first() else { return 0 };
    // The handle stays the program's: the new conversation takes it.
    let new = st().convs[(n - HCONV_BASE) as usize].take();
    if let Some(mut x) = new {
        x.h = h;
        x.links = links.clone();
        let partner = x.partner;
        st().convs[(h - HCONV_BASE) as usize] = Some(x);
        if let Some(p) = conv(partner) {
            p.partner = h;
        }
        for (item, fmt, fl) in links {
            let ty = XTYP_ADVSTART | (fl & (XTYPF_NODATA | XTYPF_ACKREQ));
            if conv(h).is_some_and(|c| c.remote.is_some()) {
                if let Some(c) = conv(h) {
                    c.links.retain(|l| !(l.0 == item && l.1 == fmt));
                }
                remote_transaction(h, item, fmt, ty, Vec::new(), 5000);
            } else {
                let _ = transact(h, item, fmt, ty, Vec::new());
            }
        }
    }
    crate::handle(h)
}

/// DdeQueryConvInfo(hconv, transaction, CONVINFO): cb, hUser, the
/// partner, its service, the service asked for, the topic, the item,
/// format, type, status (ST_CONNECTED 1, ST_CLIENT 0x10, ST_ISSELF
/// 0x100), state (XST_CONNECTED 2), last error, the list, the
/// CONVCONTEXT, the windows (a conversation in messages'). Its cb
/// comes back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryConvInfo(h: u32, x: u32, p: usize) -> u32 {
    let Some(c) = conv(h) else { return 0 };
    if p == 0 {
        return 0;
    }
    let cb = rd(p, 0).min(crate::at(96, 152) as u32);
    // An asynchronous transaction (not QID_SYNC): its item, format and
    // type, and XST_ADVACKRCVD... as XST_CONNECTED; none such: 0.
    let (mut item, mut fmt, mut ty) = (0, 0, 0);
    if x != 0xffff_ffff {
        let remote = c.remote.as_ref().and_then(|r| r.xacts.iter().find(|t| t.id == x && t.asynchronous && !t.abandoned)).map(|t| (t.item, t.fmt, t.ty));
        let held = conv(c.partner).and_then(|s| {
            s.queue.iter().find_map(|q| match q {
                Held::Xact { client, item, fmt, ty, id, .. } if *client == h && *id == x => Some((*item, *fmt, *ty)),
                _ => None,
            })
        });
        match remote.or(held) {
            Some(t) => (item, fmt, ty) = t,
            None => {
                set_error(c.inst, DMLERR_UNFOUND_QUEUE_ID);
                return 0;
            }
        }
    }
    let Some(c) = conv(h) else { return 0 };
    let self_ = conv(c.partner).is_some_and(|q| q.inst == c.inst);
    let status = (c.connected as u32) | if c.client { 0x10 } else { 0 } | if self_ { 0x100 } else { 0 } | if c.blocked == 1 { 8 } else { 0 };
    let mut b = Vec::with_capacity(152);
    for x in [cb as usize, c.user, c.partner as usize, c.service as usize, c.service as usize, c.topic as usize, item as usize] {
        b.extend_from_slice(&x.to_le_bytes());
    }
    for x in [fmt, ty, status, if c.connected { 2 } else { 0 }, 0] {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.resize(b.len().next_multiple_of(crate::W), 0);
    b.extend_from_slice(&(c.list as usize).to_le_bytes());
    b.extend_from_slice(&c.ctx);
    b.resize(b.len().next_multiple_of(crate::W), 0);
    let (w, pw) = c.remote.as_ref().map_or((0, 0), |r| (r.wnd as u32, r.partner));
    b.extend_from_slice(&(w as usize).to_le_bytes());
    b.extend_from_slice(&(pw as usize).to_le_bytes());
    let n = (cb as usize).min(b.len());
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, n) };
    cb
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeSetUserHandle(h: u32, _x: u32, u: usize) -> i32 {
    match conv(h) {
        Some(c) => {
            c.user = u;
            1
        }
        None => 0,
    }
}

// ---- Transactions ----

/// A client transaction on `h` (with the client's data for a poke or an
/// execute): the result (a data handle of the client's, TRUE, or 0).
/// A transaction between this process's instances: None if the server's
/// callback blocked it (CBR_BLOCK).
fn transact(h: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>) -> Option<u32> {
    let Some(c) = conv(h) else { return Some(0) };
    let (client, partner, topic) = (c.inst, c.partner, c.topic);
    if !c.connected || !c.client {
        set_error(client, DMLERR_NO_CONV_ESTABLISHED);
        return Some(0);
    }
    let Some(server) = conv(partner).map(|p| p.inst) else { return Some(0) };
    let sflags = inst(server).map_or(0, |i| i.flags);
    let fail = |f: u32| sflags & f != 0;
    let r = match ty & !(XTYPF_NODATA | XTYPF_ACKREQ) {
        XTYP_REQUEST if !fail(CBF_FAIL_REQUESTS) => {
            let d = callback(server, XTYP_REQUEST, fmt, partner, topic, item, 0, 0, 0);
            if d == CBR_BLOCK {
                return None;
            }
            match (d != 0).then(|| take_data(d)).flatten() {
                Some((b, _, f)) => new_data(b, item, if f != 0 { f } else { fmt }, false),
                None => 0,
            }
        }
        XTYP_POKE if !fail(CBF_FAIL_POKES) => {
            let d = new_data(bytes, item, fmt, false);
            let a = callback(server, XTYP_POKE, fmt, partner, topic, item, d, 0, 0);
            free_data(d);
            if a == CBR_BLOCK {
                return None;
            }
            (a & DDE_FACK != 0) as u32
        }
        XTYP_EXECUTE if !fail(CBF_FAIL_EXECUTES) => {
            let d = new_data(bytes, 0, fmt, false);
            let a = callback(server, XTYP_EXECUTE, 0, partner, topic, 0, d, 0, 0);
            free_data(d);
            if a == CBR_BLOCK {
                return None;
            }
            (a & DDE_FACK != 0) as u32
        }
        XTYP_ADVSTART if !fail(CBF_FAIL_ADVISES) => {
            let r = callback(server, XTYP_ADVSTART, fmt, partner, topic, item, 0, 0, 0);
            if r == CBR_BLOCK {
                return None;
            }
            let ok = r != 0;
            if ok && let Some(c) = conv(h) {
                c.links.retain(|l| !(l.0 == item && l.1 == fmt));
                c.links.push((item, fmt, ty));
                monitor_link(h, item, fmt, ty & XTYPF_NODATA != 0, true);
            }
            ok as u32
        }
        XTYP_ADVSTOP => {
            if let Some(c) = conv(h) {
                let nodata = c.links.iter().find(|l| l.0 == item && l.1 == fmt).is_some_and(|l| l.2 & XTYPF_NODATA != 0);
                c.links.retain(|l| !(l.0 == item && l.1 == fmt));
                monitor_link(h, item, fmt, nodata, false);
            }
            callback(server, XTYP_ADVSTOP, fmt, partner, topic, item, 0, 0, 0);
            1
        }
        _ => 0,
    };
    if r == 0 {
        set_error(client, DMLERR_NOTPROCESSED);
    }
    Some(r)
}

/// DdeClientTransaction(data, n, hconv, item, format, type, timeout,
/// &result): n -1 means `data` is a data handle.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeClientTransaction(p: *const u8, n: u32, h: u32, item: u32, fmt: u32, ty: u32, timeout: u32, res: usize) -> usize {
    let bytes = if n == 0xffff_ffff {
        take_data(p as u32).map(|d| d.0).unwrap_or_default()
    } else if p.is_null() {
        Vec::new()
    } else {
        unsafe { core::slice::from_raw_parts(p, n as usize) }.to_vec()
    };
    if conv(h).is_none() {
        return 0;
    }
    if conv(h).is_some_and(|c| c.remote.is_some()) {
        return crate::handle(client_transaction(h, item, fmt, ty, bytes, timeout, res));
    }
    let sh = conv(h).map_or(0, |c| c.partner);
    if timeout == TIMEOUT_ASYNC {
        // TIMEOUT_ASYNC: the transaction's ID, then its completion (once
        // the server's callbacks take it).
        let id = {
            let s = st();
            let x = s.next_xact;
            s.next_xact += 1;
            x
        };
        if res != 0 {
            wr(res, 0, id);
        }
        let held = Held::Xact { client: h, item, fmt, ty, bytes, id };
        if is_blocked(sh) {
            hold(sh, held, false);
        } else {
            run_held(sh, held);
        }
        return 1;
    }
    // Synchronous: while the server's callbacks are held its caller waits
    // (the thread's messages run: something may enable them).
    let start = crate::kern::tick_count();
    loop {
        let left = timeout.saturating_sub(crate::kern::tick_count().wrapping_sub(start));
        if is_blocked(sh) && !pump_until(|| !is_blocked(sh), left) {
            let client = conv(h).map_or(0, |c| c.inst);
            set_error(client, timeout_error(ty));
            return 0;
        }
        if let Some(r) = transact(h, item, fmt, ty, bytes.clone()) {
            if res != 0 {
                wr(res, 0, if r != 0 { DDE_FACK } else { 0 });
            }
            return crate::handle(r);
        }
        // CBR_BLOCK: held until the server enables its callbacks.
        if let Some(c) = conv(sh) {
            c.blocked = 1;
        }
    }
}

/// A transaction type's DMLERR_*ACKTIMEOUT.
fn timeout_error(ty: u32) -> u32 {
    match ty & !(XTYPF_NODATA | XTYPF_ACKREQ) {
        XTYP_REQUEST => DMLERR_DATAACKTIMEOUT,
        XTYP_POKE => DMLERR_POKEACKTIMEOUT,
        XTYP_EXECUTE => DMLERR_EXECACKTIMEOUT,
        XTYP_ADVSTART => DMLERR_ADVACKTIMEOUT,
        _ => DMLERR_UNADVACKTIMEOUT,
    }
}

/// DdePostAdvise(inst, topic, item): each advise link on them gets the
/// server's data (XTYP_ADVREQ) as XTYP_ADVDATA (none with XTYPF_NODATA).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdePostAdvise(id: u32, topic: u32, item: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    // Every link of the call (another process's conversations keep theirs
    // on the server's side, this process's on the client's), so that
    // each XTYP_ADVREQ's dwData1 counts those still to come.
    let mut all: Vec<(u32, u32, u32, u32)> = Vec::new();
    let servers: Vec<(u32, u32, bool)> = st().convs.iter().flatten().filter(|c| c.inst == id && !c.client && c.connected && (topic == 0 || c.topic == topic)).map(|c| (c.h, c.partner, c.remote.is_some())).collect();
    for (sh, ch, remote) in servers {
        let Some(holder) = conv(if remote { sh } else { ch }) else { continue };
        all.extend(holder.links.iter().filter(|l| item == 0 || l.0 == item).map(|l| (sh, l.0, l.1, l.2)));
    }
    let n = all.len() as u32;
    for (k, (sh, it, fmt, fl)) in all.into_iter().enumerate() {
        advise_one(sh, it, fmt, fl, n - 1 - k as u32);
    }
    1
}

/// One advise link's data: the server's XTYP_ADVREQ, then the client's
/// XTYP_ADVDATA (this process's) or WM_DDE_DATA (another's); held while
/// either's callbacks are.
fn advise_one(sh: u32, it: u32, fmt: u32, fl: u32, left: u32) {
    let Some(c) = conv(sh) else { return };
    if !c.connected {
        return;
    }
    if is_blocked(sh) {
        hold(sh, Held::AdvReq(it, fmt, fl), false);
        return;
    }
    let (id, topic, ch, remote) = (c.inst, c.topic, c.partner, c.remote.is_some());
    // dwData1: the XTYP_ADVREQs of this DdePostAdvise still to come.
    let d = callback(id, XTYP_ADVREQ, fmt, sh, topic, it, 0, left as usize, 0);
    if d == CBR_BLOCK {
        hold(sh, Held::AdvReq(it, fmt, fl), true);
        return;
    }
    if d == 0 {
        return;
    }
    let Some((b, _, _)) = take_data(d) else { return };
    if remote {
        let ack = if fl & XTYPF_ACKREQ != 0 { dde::F_ACKREQ } else { 0 };
        let g = if fl & XTYPF_NODATA != 0 { 0 } else { new_block(&head(dde::F_RELEASE | ack, fmt), &b) };
        if !post(sh, WM_DDE_DATA, PackDDElParam(WM_DDE_DATA, g, atom_of(it) as usize)) && g != 0 {
            crate::kern::global_free(g);
        }
        return;
    }
    let data = (fl & XTYPF_NODATA == 0).then_some(b);
    let held = Held::AdvData(it, fmt, data);
    if is_blocked(ch) {
        hold(ch, held, false);
    } else {
        run_held(ch, held);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeAbandonTransaction(id: u32, h: u32, x: u32) -> i32 {
    abandon(id, h, x)
}

/// DdeEnableCallback(inst, hconv, cmd): EC_ENABLEALL, EC_ENABLEONE,
/// EC_DISABLE for a conversation or all of the instance's (and those it
/// makes after, for EC_DISABLE); EC_QUERYWAITING: is anything held?
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeEnableCallback(id: u32, h: u32, cmd: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    let targets: Vec<u32> = if h == 0 { st().convs.iter().flatten().filter(|c| c.inst == id).map(|c| c.h).collect() } else { conv(h).filter(|c| c.inst == id).map(|c| c.h).into_iter().collect() };
    if h != 0 && targets.is_empty() {
        set_error(id, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    if cmd == EC_QUERYWAITING {
        return targets.iter().any(|&t| conv(t).is_some_and(|c| !c.queue.is_empty())) as i32;
    }
    let state = match cmd {
        EC_ENABLEALL => 0,
        EC_ENABLEONE => 2,
        EC_DISABLE => 1,
        _ => {
            set_error(id, DMLERR_INVALIDPARAMETER);
            return 0;
        }
    };
    if h == 0
        && let Some(i) = inst(id)
    {
        i.blocked = state == 1;
    }
    let w = inst(id).map_or(0, |i| i.wnd);
    for t in targets {
        let Some(c) = conv(t) else { continue };
        c.blocked = state;
        // The held ones run from the message loop, after this returns.
        if state != 1 && !c.queue.is_empty() {
            crate::user32::PostMessageA(w as u32, WM_DDEML_REPLAY, 0, t as usize);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeImpersonateClient(h: u32) -> i32 {
    conv(h).is_some() as i32
}

/// DdeSetQualityOfService(hwnd, new, previous): kept as the default
/// (SECURITY_IMPERSONATION_LEVEL 2, dynamic tracking, effective only).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeSetQualityOfService(_h: u32, _new: usize, prev: usize) -> i32 {
    if prev != 0 {
        wr(prev, 0, 12);
        wr(prev, 4, 2);
        wr(prev, 8, 0x0101);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeGetQualityOfService(_c: u32, _s: u32, q: usize) -> i32 {
    if q != 0 {
        wr(q, 0, 12);
        wr(q, 4, 2);
        wr(q, 8, 0x0101);
    }
    1
}

// ---- Conversations in WM_DDE_* messages ----

/// The class of DDEML's windows.
pub const CLASS: &[u8] = b"RS2DDEML";

fn make_window() -> u16 {
    let c = crate::z(CLASS);
    let w = crate::user32::CreateWindowExA(0, c.as_ptr() as usize, 0, crate::wnd::WS_POPUP, 0, 0, 0, 0, 0, 0, 0, 0) as u16;
    mark_window(w);
    w
}

fn c_is_inst_window(w: u16) -> bool {
    st().insts.iter().any(|i| i.wnd == w)
}

fn inst_of_window(w: u16) -> Option<u32> {
    st().insts.iter().find(|i| i.wnd == w).map(|i| i.id)
}

fn atom_name(a: u16) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a as u32, b.as_mut_ptr(), b.len() as u32) } as usize;
    b[..n.min(255)].to_vec()
}

/// A global atom of an HSZ's name (counted once more; 0 for none).
fn atom_of(h: u32) -> u16 {
    let Some(s) = str_of(h) else { return 0 };
    let z = crate::z(&s.name);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) as u16 }
}

fn delete_atom(a: u16) {
    if a >= 0xc000 {
        unsafe { WinDeleteAtom(WinQuerySystemAtomTable(), a as u32) };
    }
}

/// An HSZ of an atom's name (a reference of its own; 0 for none).
fn hsz_of_atom(a: u16) -> u32 {
    if a == 0 { 0 } else { make_str(atom_name(a)) }
}

fn free_hsz(h: u32) {
    if h != 0 {
        DdeFreeStringHandle(0, h);
    }
}

/// A GMEM_DDESHARE block: a head (flags, format) and data.
fn new_block(head: &[u8], data: &[u8]) -> usize {
    let g = crate::kern::global_alloc(0x2002, (head.len() + data.len()).max(1) as usize);
    let p = crate::kern::global_lock(g);
    if p != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(head.as_ptr(), p as *mut u8, head.len());
            core::ptr::copy_nonoverlapping(data.as_ptr(), (p as *mut u8).add(head.len()), data.len());
        }
        crate::kern::global_unlock(g);
    }
    g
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

/// A block's flags, format and data (DDEDATA, DDEPOKE, DDEADVISE).
fn block_parts(g: usize) -> (u16, u32, Vec<u8>) {
    let b = block_bytes(g);
    if b.len() < 4 {
        return (0, 0, Vec::new());
    }
    (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]) as u32, b[4..].to_vec())
}

fn head(flags: u16, fmt: u32) -> [u8; 4] {
    let (f, t) = (flags.to_le_bytes(), (fmt as u16).to_le_bytes());
    [f[0], f[1], t[0], t[1]]
}

/// Post a message to a conversation's partner (from its window).
fn post(hc: u32, m: u32, lp: usize) -> bool {
    let Some(r) = conv(hc).and_then(|c| c.remote.as_ref()) else { return false };
    crate::user32::PostMessageA(r.partner, m, r.wnd as usize, lp) != 0
}

/// The conversation of window `w` with `partner` (a live one first).
fn conv_at(w: u16, partner: u32) -> Option<u32> {
    let mine = |c: &&Conv| c.remote.as_ref().is_some_and(|r| r.wnd == w && r.partner == partner);
    let all = st().convs.iter().flatten();
    all.clone().filter(mine).find(|c| c.connected).or_else(|| all.filter(mine).last()).map(|c| c.h)
}

/// The procedure of DDEML's windows (RS2DDEML).
pub fn wnd_proc(h: u16, m: u16, wp: usize, lp: usize) -> usize {
    let m32 = m as u32;
    match m32 {
        WM_DDEML_MONITOR => {
            monitor_event(h, wp, lp as *mut u8);
            0
        }
        WM_DDEML_REGISTER => {
            registered(h, wp != 0, lp as *mut u8);
            0
        }
        WM_DDE_INITIATE => {
            if let Some(id) = inst_of_window(h) {
                server_initiate(id, h, wp as u32, lp);
            }
            0
        }
        WM_DDE_ACK if st().connecting.as_ref().is_some_and(|c| c.1 == h) => {
            initiate_ack(h, wp as u32, lp);
            0
        }
        WM_DDE_TERMINATE..=WM_DDE_EXECUTE => {
            match conv_at(h, wp as u32) {
                Some(hc) => conv_message(hc, m32, lp),
                None => stray(h, m32, wp, lp),
            }
            0
        }
        WM_DDEML_REPLAY => {
            replay(lp as u32);
            0
        }
        m if m == crate::wnd::W_CLOSE as u32 => {
            crate::user32::DestroyWindow(h as u32);
            0
        }
        _ => crate::wnd::def_window_proc(h, m, wp, lp),
    }
}

/// A message for no conversation: what it carries is let go (a late
/// answer, a partner that does not know the conversation ended).
fn stray(h: u16, m: u32, wp: usize, lp: usize) {
    match m {
        WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE | WM_DDE_ACK => {
            let (lo, hi) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            if m != WM_DDE_ACK && lo != 0 && dde::block_flags(lo) & dde::F_RELEASE != 0 {
                crate::kern::global_free(lo);
            }
            if hi < 0x10000 {
                delete_atom(hi as u16);
            }
        }
        WM_DDE_REQUEST | WM_DDE_UNADVISE => delete_atom((lp >> 16) as u16),
        // (A WM_DDE_TERMINATE for a conversation we do not have is not
        // answered: two such partners would answer each other forever.)
        _ => {}
    }
    let _ = (h, wp);
}

// ---- Server side ----

/// WM_DDE_INITIATE at an instance's window: a conversation for each
/// (service, topic) it takes, each answered with a WM_DDE_ACK from a
/// window of its own.
fn server_initiate(id: u32, _h: u16, client: u32, lp: usize) {
    // Our own instances' broadcasts (this process's servers were asked
    // directly).
    if client <= 0xffff && c_is_inst_window(client as u16) {
        return;
    }
    let Some(i) = inst(id) else { return };
    if i.flags & (APPCMD_CLIENTONLY | CBF_FAIL_CONNECTIONS) != 0 || is_monitor(i.flags) {
        return;
    }
    let (svc, topic) = (hsz_of_atom(lp as u16), hsz_of_atom((lp >> 16) as u16));
    let take = svc == 0 || i.services.contains(&svc) || (!i.filter && i.flags & APPCMD_FILTERINITS == 0);
    let pairs = if !take {
        Vec::new()
    } else if svc == 0 || topic == 0 {
        wild_pairs(id, svc, topic, 0, false)
    } else {
        let r = callback(id, XTYP_CONNECT, 0, 0, topic, svc, 0, 0, 0);
        if r != 0 && r != CBR_BLOCK { alloc::vec![(svc, topic)] } else { Vec::new() }
    };
    for (s, t) in pairs {
        let w = make_window();
        if w == 0 {
            continue;
        }
        let remote = Remote { wnd: w, partner: client, xacts: Vec::new(), ended: false };
        let hc = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: id, partner: 0, service: s, topic: t, client: false, connected: true, user: 0, list: 0, links: Vec::new(), ctx: [0; CC], remote: Some(remote), blocked: inst_blocked(id), queue: VecDeque::new() }) as u32;
        if let Some(c) = conv(hc) {
            c.h = hc;
        }
        for x in [s, t] {
            if x != 0 {
                DdeKeepStringHandle(0, x);
            }
        }
        let ack = (atom_of(s) as u32) | (atom_of(t) as u32) << 16;
        crate::user32::SendMessageA(client, WM_DDE_ACK, w as usize, ack as usize);
        monitor_conv(hc, true);
        if inst(id).is_some_and(|i| i.flags & CBF_SKIP_CONNECT_CONFIRMS == 0) {
            callback(id, XTYP_CONNECT_CONFIRM, 0, hc, t, s, 0, 0, 0);
        }
    }
    free_hsz(svc);
    free_hsz(topic);
}

/// A DDEACK status of a callback's answer (DDE_FACK, DDE_FBUSY, the
/// application's bits).
fn status_of(r: u32) -> u32 {
    if r == CBR_BLOCK { 0x4000 } else { r & 0xc0ff }
}

/// A client's message at a server conversation: false if the callback
/// blocked it (CBR_BLOCK: the message is left as it came, to be held).
fn server_message(hc: u32, m: u32, lp: usize) -> bool {
    let Some(c) = conv(hc) else { return true };
    let (id, topic, connected) = (c.inst, c.topic, c.connected);
    let flags = inst(id).map_or(0, |i| i.flags);
    if m == WM_DDE_TERMINATE {
        ended(hc);
        return true;
    }
    if !connected {
        stray(c.remote.as_ref().map_or(0, |r| r.wnd), m, 0, lp);
        return true;
    }
    match m {
        WM_DDE_REQUEST => {
            let (fmt, a) = (lp & 0xffff, (lp >> 16) as u16);
            let item = hsz_of_atom(a);
            let d = if flags & CBF_FAIL_REQUESTS == 0 { callback(id, XTYP_REQUEST, fmt as u32, hc, topic, item, 0, 0, 0) } else { 0 };
            if d == CBR_BLOCK {
                free_hsz(item);
                return false;
            }
            match (d != 0).then(|| take_data(d)).flatten() {
                Some((b, _, f)) => {
                    let g = new_block(&head(dde::F_RELEASE | dde::F_RESPONSE, if f != 0 { f } else { fmt as u32 }), &b);
                    post(hc, WM_DDE_DATA, PackDDElParam(WM_DDE_DATA, g, a as usize));
                }
                None => {
                    post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, 0, a as usize));
                }
            }
            free_hsz(item);
        }
        WM_DDE_POKE => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            let (fl, fmt, b) = block_parts(g);
            let item = hsz_of_atom(a as u16);
            let st_ = if flags & CBF_FAIL_POKES == 0 {
                let d = new_data(b, item, fmt, false);
                let r = callback(id, XTYP_POKE, fmt, hc, topic, item, d, 0, 0);
                free_data(d);
                if r == CBR_BLOCK {
                    free_hsz(item);
                    return false;
                }
                status_of(r)
            } else {
                0
            };
            FreeDDElParam(m, lp);
            if st_ & DDE_FACK != 0 && fl & dde::F_RELEASE != 0 {
                crate::kern::global_free(g);
            }
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, st_ as usize, a));
            free_hsz(item);
        }
        WM_DDE_EXECUTE => {
            let mut b = block_bytes(lp);
            if let Some(n) = b.iter().position(|&x| x == 0) {
                b.truncate(n + 1);
            }
            let st_ = if flags & CBF_FAIL_EXECUTES == 0 {
                let d = new_data(b, 0, 1, false);
                let r = callback(id, XTYP_EXECUTE, 0, hc, topic, 0, d, 0, 0);
                free_data(d);
                if r == CBR_BLOCK {
                    return false;
                }
                status_of(r)
            } else {
                0
            };
            // The commands go back with the ACK (their owner frees them).
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, st_ as usize, lp));
        }
        WM_DDE_ADVISE => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            let (fl, fmt, _) = block_parts(g);
            let item = hsz_of_atom(a as u16);
            let r = if flags & CBF_FAIL_ADVISES == 0 { callback(id, XTYP_ADVSTART, fmt, hc, topic, item, 0, 0, 0) } else { 0 };
            if r == CBR_BLOCK {
                free_hsz(item);
                return false;
            }
            FreeDDElParam(m, lp);
            let ok = r != 0;
            if ok {
                let xf = if fl & dde::F_DEFERUPD != 0 { XTYPF_NODATA } else { 0 } | if fl & dde::F_ACKREQ != 0 { XTYPF_ACKREQ } else { 0 };
                if let Some(c) = conv(hc) {
                    if let Some(i) = c.links.iter().position(|l| l.0 == item && l.1 == fmt) {
                        let old = c.links.remove(i);
                        free_hsz(old.0);
                    }
                    c.links.push((item, fmt, xf));
                }
                monitor_link(hc, item, fmt, xf & XTYPF_NODATA != 0, true);
                crate::kern::global_free(g);
            } else {
                free_hsz(item);
            }
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, if ok { DDE_FACK as usize } else { 0 }, a));
        }
        WM_DDE_UNADVISE => {
            let (fmt, a) = (lp & 0xffff, (lp >> 16) as u16);
            let item = hsz_of_atom(a);
            let gone: Vec<(u32, u32, u32)> = conv(hc).map(|c| c.links.iter().copied().filter(|l| (item == 0 || l.0 == item) && (fmt == 0 || l.1 == fmt as u32)).collect()).unwrap_or_default();
            if let Some(c) = conv(hc) {
                c.links.retain(|l| !gone.contains(l));
            }
            for (it, f, xf) in gone {
                monitor_link(hc, it, f, xf & XTYPF_NODATA != 0, false);
                callback(id, XTYP_ADVSTOP, f, hc, topic, it, 0, 0, 0);
                free_hsz(it);
            }
            free_hsz(item);
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, DDE_FACK as usize, a as usize));
        }
        WM_DDE_ACK => {
            // The client's acknowledgement of advise data.
            let (_, a) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            delete_atom(a as u16);
        }
        _ => {}
    }
    true
}

// ---- Client side ----

/// Broadcast WM_DDE_INITIATE for (service, topic) from the instance's
/// window: the conversations the answers made.
fn connect_remote(id: u32, svc: u32, topic: u32, all: bool, list: u32) -> Vec<u32> {
    let Some(w) = inst(id).map(|i| i.wnd).filter(|&w| w != 0) else { return Vec::new() };
    let saved = st().connecting.take();
    st().connecting = Some((id, w, list, all, Vec::new()));
    let (a, t) = (atom_of(svc), atom_of(topic));
    crate::user32::SendMessageA(0xffff, WM_DDE_INITIATE, w as usize, (a as u32 | (t as u32) << 16) as usize);
    delete_atom(a);
    delete_atom(t);
    let found = st().connecting.take().map(|c| c.4).unwrap_or_default();
    st().connecting = saved;
    found
}

/// A server's WM_DDE_ACK to our WM_DDE_INITIATE: a conversation (one
/// server only for DdeConnect: the others are told it is over).
fn initiate_ack(h: u16, server: u32, lp: usize) {
    let (a, t) = (lp as u16, (lp >> 16) as u16);
    let (svc, topic) = (hsz_of_atom(a), hsz_of_atom(t));
    delete_atom(a);
    delete_atom(t);
    let Some((id, _, list, all, found)) = st().connecting.as_ref().map(|c| (c.0, c.1, c.2, c.3, c.4.len())) else { return };
    if !all && found > 0 {
        crate::user32::PostMessageA(server, WM_DDE_TERMINATE, h as usize, 0);
        free_hsz(svc);
        free_hsz(topic);
        return;
    }
    let remote = Remote { wnd: h, partner: server, xacts: Vec::new(), ended: false };
    let hc = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: id, partner: 0, service: svc, topic, client: true, connected: true, user: 0, list, links: Vec::new(), ctx: [0; CC], remote: Some(remote), blocked: inst_blocked(id), queue: VecDeque::new() }) as u32;
    if let Some(c) = conv(hc) {
        c.h = hc;
    }
    monitor_conv(hc, true);
    if let Some(c) = st().connecting.as_mut() {
        c.4.push(hc);
    }
}

/// A client transaction with a server in messages: posted, then waited
/// for (or left to complete with XTYP_XACT_COMPLETE).
fn client_transaction(hc: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>, timeout: u32, res: usize) -> u32 {
    let id = conv(hc).map_or(0, |c| c.inst);
    if timeout == TIMEOUT_ASYNC {
        let Some(x) = start(hc, item, fmt, ty, bytes, true) else { return 0 };
        if res != 0 {
            wr(res, 0, x);
        }
        return 1;
    }
    let (r, status) = remote_transaction(hc, item, fmt, ty, bytes, timeout);
    if res != 0 {
        wr(res, 0, status);
    }
    if r == 0 && inst(id).is_some_and(|i| i.last_error == 0) {
        set_error(id, DMLERR_NOTPROCESSED);
    }
    r
}

/// A synchronous transaction: (result, status).
fn remote_transaction(hc: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>, timeout: u32) -> (u32, u32) {
    let Some(x) = start(hc, item, fmt, ty, bytes, false) else { return (0, 0) };
    let id = conv(hc).map_or(0, |c| c.inst);
    let done = || conv(hc).and_then(|c| c.remote.as_ref()).is_none_or(|r| r.xacts.iter().find(|t| t.id == x).is_none_or(|t| t.done));
    if !pump_until(done, timeout) {
        // Timed out: its answer, if it comes, is dropped.
        if let Some(t) = conv(hc).and_then(|c| c.remote.as_mut()).and_then(|r| r.xacts.iter_mut().find(|t| t.id == x)) {
            t.abandoned = true;
        }
        let e = match ty & !(XTYPF_NODATA | XTYPF_ACKREQ) {
            XTYP_REQUEST => DMLERR_DATAACKTIMEOUT,
            XTYP_POKE => DMLERR_POKEACKTIMEOUT,
            XTYP_EXECUTE => DMLERR_EXECACKTIMEOUT,
            XTYP_ADVSTART => DMLERR_ADVACKTIMEOUT,
            _ => DMLERR_UNADVACKTIMEOUT,
        };
        set_error(id, e);
        return (0, 0);
    }
    let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) else { return (0, 0) };
    match r.xacts.iter().position(|t| t.id == x) {
        Some(i) => {
            let t = r.xacts.remove(i);
            (t.result, t.status)
        }
        // The conversation ended meanwhile.
        None => (0, 0),
    }
}

/// Post a client transaction's message: its ID.
fn start(hc: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>, asynchronous: bool) -> Option<u32> {
    let c = conv(hc)?;
    let id = c.inst;
    if !c.connected || !c.client {
        set_error(id, DMLERR_NO_CONV_ESTABLISHED);
        return None;
    }
    let base = ty & !(XTYPF_NODATA | XTYPF_ACKREQ);
    let a = if base == XTYP_EXECUTE { 0 } else { atom_of(item) } as u32;
    let mut mem = 0;
    let (m, lp) = match base {
        XTYP_REQUEST => (WM_DDE_REQUEST, (fmt & 0xffff | a << 16) as usize),
        XTYP_POKE => {
            mem = new_block(&head(dde::F_RELEASE, fmt), &bytes);
            (WM_DDE_POKE, PackDDElParam(WM_DDE_POKE, mem, a as usize))
        }
        XTYP_EXECUTE => {
            let mut b = bytes;
            if b.last() != Some(&0) {
                b.push(0);
            }
            mem = new_block(&[], &b);
            (WM_DDE_EXECUTE, mem)
        }
        XTYP_ADVSTART => {
            let fl = if ty & XTYPF_NODATA != 0 { dde::F_DEFERUPD } else { 0 } | if ty & XTYPF_ACKREQ != 0 { dde::F_ACKREQ } else { 0 };
            mem = new_block(&head(fl, fmt), &[]);
            (WM_DDE_ADVISE, PackDDElParam(WM_DDE_ADVISE, mem, a as usize))
        }
        XTYP_ADVSTOP => (WM_DDE_UNADVISE, (fmt & 0xffff | a << 16) as usize),
        _ => {
            delete_atom(a as u16);
            set_error(id, DMLERR_INVALIDPARAMETER);
            return None;
        }
    };
    let x = {
        let s = st();
        let x = s.next_xact;
        s.next_xact += 1;
        x
    };
    let t = Xact { ty, item, fmt, id: x, asynchronous, mem: mem as u32, done: false, result: 0, status: 0, abandoned: false };
    if let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) {
        r.xacts.push(t);
    }
    if !post(hc, m, lp) {
        if let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) {
            r.xacts.retain(|t| t.id != x);
        }
        FreeDDElParam(m, lp);
        crate::kern::global_free(mem);
        delete_atom(a as u16);
        set_error(id, DMLERR_POSTMSG_FAILED);
        return None;
    }
    Some(x)
}

/// Run the thread's messages until `done` (true) or `ms` pass (false).
fn pump_until(done: impl Fn() -> bool, ms: u32) -> bool {
    let start = crate::kern::tick_count();
    loop {
        if done() {
            return true;
        }
        if crate::kern::tick_count().wrapping_sub(start) >= ms {
            return false;
        }
        match crate::wnd::get_message(0, 0, 0, Some(1)) {
            Some(m) if m.msg == crate::wnd::W_QUIT as u32 => {
                // For the program's own loop.
                crate::user32::PostQuitMessage(m.wp as i32);
                return done();
            }
            Some(m) => {
                crate::wnd::translate(&m);
                crate::wnd::dispatch(&m, false);
            }
            None => unsafe {
                os2::DosSleep(1);
            },
        }
    }
}

/// The oldest transaction still waiting, answered: (result, status).
fn finish(hc: u32, result: u32, status: u32) {
    let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) else { return };
    let Some(i) = r.xacts.iter().position(|t| !t.done) else {
        if result > 1 {
            free_data(result);
        }
        return;
    };
    let (item, fmt, ty) = (r.xacts[i].item, r.xacts[i].fmt, r.xacts[i].ty);
    let base = ty & !(XTYPF_NODATA | XTYPF_ACKREQ);
    // An advise loop the server took (or stopped).
    if let Some(c) = conv(hc) {
        if base == XTYP_ADVSTART && status & DDE_FACK != 0 {
            c.links.retain(|l| !(l.0 == item && l.1 == fmt));
            c.links.push((item, fmt, ty));
            monitor_link(hc, item, fmt, ty & XTYPF_NODATA != 0, true);
        } else if base == XTYP_ADVSTOP {
            let gone: Vec<(u32, u32, u32)> = c.links.iter().copied().filter(|l| l.0 == item && (fmt == 0 || l.1 == fmt)).collect();
            c.links.retain(|l| !gone.contains(l));
            for (it, f, fl) in gone {
                monitor_link(hc, it, f, fl & XTYPF_NODATA != 0, false);
            }
        }
    }
    let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) else { return };
    let t = &mut r.xacts[i];
    if t.abandoned || t.asynchronous {
        let t = r.xacts.remove(i);
        if t.asynchronous && !t.abandoned {
            let data = if base == XTYP_REQUEST { result } else { 0 };
            run_held(hc, Held::Complete(t.fmt, t.item, data, t.id, status));
            if result > 1 && data == 0 {
                free_data(result);
            }
            return;
        }
        if result > 1 {
            free_data(result);
        }
        return;
    }
    t.done = true;
    t.result = result;
    t.status = status;
}

/// The kind of the oldest transaction still waiting (and its block).
fn waiting(hc: u32) -> Option<(u32, u32)> {
    let r = conv(hc)?.remote.as_ref()?;
    r.xacts.iter().find(|t| !t.done).map(|t| (t.ty & !(XTYPF_NODATA | XTYPF_ACKREQ), t.mem))
}

/// A server's message at a client conversation: false if the callback
/// blocked it (CBR_BLOCK on advise data).
fn client_message(hc: u32, m: u32, lp: usize) -> bool {
    let Some(c) = conv(hc) else { return true };
    let (id, topic, connected) = (c.inst, c.topic, c.connected);
    if m == WM_DDE_TERMINATE {
        ended(hc);
        return true;
    }
    if !connected {
        stray(c.remote.as_ref().map_or(0, |r| r.wnd), m, 0, lp);
        return true;
    }
    match m {
        WM_DDE_DATA => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            let a = a as u16;
            let (fl, mut fmt, b) = if g != 0 { block_parts(g) } else { (0, 0, Vec::new()) };
            let item = hsz_of_atom(a);
            let link = conv(hc).and_then(|c| c.links.iter().copied().find(|l| l.0 == item && (g == 0 || l.1 == fmt)));
            let mut ack_req = fl & dde::F_ACKREQ != 0;
            let mut status = DDE_FACK;
            if fl & dde::F_RESPONSE != 0 && waiting(hc).is_some_and(|w| w.0 == XTYP_REQUEST) {
                finish(hc, new_data(b, item, fmt, false), DDE_FACK);
            } else if fl & dde::F_RESPONSE != 0 {
                // The answer to a request given up: taken, not wanted.
            } else {
                // An advise loop's data (none for a XTYPF_NODATA link).
                if g == 0 {
                    fmt = link.map_or(0, |l| l.1);
                    ack_req = link.is_some_and(|l| l.2 & XTYPF_ACKREQ != 0);
                }
                let d = if g != 0 { new_data(b, item, fmt, false) } else { 0 };
                let r = callback(id, XTYP_ADVDATA, fmt, hc, topic, item, d, 0, 0);
                if d != 0 {
                    free_data(d);
                }
                if r == CBR_BLOCK {
                    free_hsz(item);
                    return false;
                }
                status = status_of(r);
            }
            FreeDDElParam(m, lp);
            // Ours to free (fRelease) unless we refuse it: then the server's.
            if g != 0 && fl & dde::F_RELEASE != 0 && (!ack_req || status & DDE_FACK != 0) {
                crate::kern::global_free(g);
            }
            if ack_req {
                post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, status as usize, a as usize));
            } else {
                delete_atom(a);
            }
            free_hsz(item);
        }
        WM_DDE_ACK => {
            let (st_, hi) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            let Some((kind, mem)) = waiting(hc) else {
                if hi < 0x10000 {
                    delete_atom(hi as u16);
                }
                return true;
            };
            match kind {
                // The commands, back.
                XTYP_EXECUTE => crate::kern::global_free(if hi != 0 { hi } else { mem as usize }),
                _ => {
                    // A refused block stays ours.
                    if st_ & DDE_FACK as usize == 0 && matches!(kind, XTYP_POKE | XTYP_ADVSTART) {
                        crate::kern::global_free(mem as usize);
                    }
                    delete_atom(hi as u16);
                }
            }
            finish(hc, (st_ & DDE_FACK as usize != 0) as u32, (st_ & 0xffff) as u32);
        }
        // Not for a client: let go.
        _ => stray(0, m, 0, lp),
    }
    true
}

// ---- The end of a conversation ----

/// DdeDisconnect of a conversation in messages: WM_DDE_TERMINATE; its
/// transactions fail.
fn terminate(hc: u32) {
    let Some(c) = conv(hc) else { return };
    if c.connected {
        monitor_conv(hc, false);
    }
    let Some(c) = conv(hc) else { return };
    c.connected = false;
    let Some(r) = c.remote.as_mut() else { return };
    if !r.ended {
        r.ended = true;
        post(hc, WM_DDE_TERMINATE, 0);
    }
    fail_all(hc);
}

/// The partner's WM_DDE_TERMINATE: answered (unless it answers ours),
/// XTYP_DISCONNECT; a server conversation's window goes.
fn ended(hc: u32) {
    let Some(c) = conv(hc) else { return };
    let (id, was) = (c.inst, c.connected);
    let server = !c.client;
    if was {
        monitor_conv(hc, false);
    }
    let Some(c) = conv(hc) else { return };
    c.connected = false;
    let Some(r) = c.remote.as_mut() else { return };
    let w = r.wnd;
    if !r.ended {
        r.ended = true;
        post(hc, WM_DDE_TERMINATE, 0);
    }
    fail_all(hc);
    if was && inst(id).is_some_and(|i| i.flags & CBF_SKIP_DISCONNECTS == 0) {
        callback(id, XTYP_DISCONNECT, 0, hc, 0, 0, 0, 0, 0);
    }
    if server && w != 0 {
        crate::user32::PostMessageA(w as u32, crate::wnd::W_CLOSE as u32, 0, 0);
    }
}

fn fail_all(hc: u32) {
    while waiting(hc).is_some() {
        finish(hc, 0, 0);
    }
}

// ---- Monitors, and registrations between processes ----
//
// As WIN16's DDEML does it (win16 ddeml.rs), so that Win32 programs' and
// Windows tasks' DDEML instances see each other: a named shared memory
// block lists every process's instances (their windows' PM windows and
// afCmd); XTYP_REGISTER and XTYP_UNREGISTER go to the other processes'
// instances as WM_DDEML_REGISTER (the service's atom and the
// instance-specific name's), and an event a monitor (APPCLASS_MONITOR)
// asked for goes to it as WM_DDEML_MONITOR: the MON*STRUCT in WIN16's
// form (16-bit fields, string handles as atoms the monitor holds) and a
// trailer (the sender's process; for a message the PM windows of hwndTo
// and wParam) in a giveable block. A Win32 monitor makes it Win32's
// MON*STRUCT, its strings HSZs of its own, for XTYP_MONITOR.

const XTYP_MONITOR: u32 = 0x80f2;
const APPCLASS_MASK: u32 = 0xf;
const APPCLASS_MONITOR: u32 = 1;
const MF_HSZ_INFO: u32 = 0x0100_0000;
const MF_SENDMSGS: u32 = 0x0200_0000;
const MF_POSTMSGS: u32 = 0x0400_0000;
const MF_CALLBACKS: u32 = 0x0800_0000;
const MF_ERRORS: u32 = 0x1000_0000;
const MF_LINKS: u32 = 0x2000_0000;
const MF_CONV: u32 = 0x4000_0000;
const MH_CREATE: u16 = 1;
const MH_KEEP: u16 = 2;
const MH_DELETE: u16 = 3;
const WM_DDEML_REGISTER: u32 = 0x03ee;
const WM_DDEML_MONITOR: u32 = 0x03ef;
/// The PM window ID of DDEML's windows (WIN16's too): a DDEML partner.
const DDEML_ID: u16 = 0xdde1;

const REG_NAME: &[u8] = b"\\SHAREMEM\\WIN16\\DDEML\0";
const REG_SLOTS: usize = 64;

unsafe extern "C" {
    #[link_name = "DOSCALLS.303"]
    fn DosGiveSharedMem(p: *const u8, pid: u32, flags: u32) -> u32;
    #[link_name = "PMWIN.844"]
    fn WinQueryWindowUShort(h: u32, i: i32) -> u32;
}

struct Registry {
    slots: [[u32; 2]; REG_SLOTS],
}

fn registry() -> Option<&'static mut Registry> {
    static P: crate::Global<usize> = crate::Global::new(0);
    if *P.get() == 0 {
        let mut p: *mut u8 = core::ptr::null_mut();
        let rw = os2::PAG_READ | os2::PAG_WRITE;
        let size = core::mem::size_of::<Registry>() as u32;
        unsafe {
            if os2::DosGetNamedSharedMem(&mut p, REG_NAME.as_ptr(), rw) != 0
                && os2::DosAllocSharedMem(&mut p, REG_NAME.as_ptr(), size, rw | os2::PAG_COMMIT) != 0
                && os2::DosGetNamedSharedMem(&mut p, REG_NAME.as_ptr(), rw) != 0
            {
                return None;
            }
        }
        *P.get() = p as usize;
    }
    unsafe { (*P.get() as *mut Registry).as_mut() }
}

fn alive(pm: u32) -> bool {
    pm != 0 && unsafe { crate::pm::WinIsWindow(crate::hab(), pm) } != 0
}

fn is_monitor(fl: u32) -> bool {
    fl & APPCLASS_MASK == APPCLASS_MONITOR
}

/// A DDEML window's PM window marked as DDEML's (a plain popup: one PM
/// window, whose ID counts for nothing else).
fn mark_window(w: u16) {
    if let Some(x) = crate::wnd::wnd(w)
        && x.client != 0
        && x.client == x.frame
    {
        unsafe { crate::pm::WinSetWindowUShort(x.client, crate::pm::QWS_ID, DDEML_ID) };
    }
}

/// Is a PM window a DDEML window (ours, another process's, a Windows
/// task's)?
fn is_ddeml_window(pm: u32) -> bool {
    pm != 0 && unsafe { WinQueryWindowUShort(pm, crate::pm::QWS_ID) } as u16 == DDEML_ID
}

/// Enter (or update) an instance in the list.
static HOOKED: crate::Global<Vec<u32>> = crate::Global::new(Vec::new());

fn register_inst(id: u32) {
    let Some(i) = inst(id) else { return };
    let (pm, fl) = (dde::pm_of(i.wnd as u32), i.flags);
    if crate::kern::host().is_none() {
        pm_hooks(id, is_monitor(fl) && fl & (MF_SENDMSGS | MF_POSTMSGS) != 0, HOOKED.get());
    }
    let Some(r) = registry() else { return };
    if pm == 0 {
        return;
    }
    let slot = r.slots.iter().position(|s| s[0] == pm).or_else(|| r.slots.iter().position(|s| !alive(s[0])));
    if let Some(k) = slot {
        r.slots[k] = [pm, fl];
    }
}

fn unregister_inst(w: u16) {
    let pm = dde::pm_of(w as u32);
    if let Some(r) = registry() {
        for s in r.slots.iter_mut().filter(|s| s[0] == pm && pm != 0) {
            *s = [0, 0];
        }
    }
}

/// Every process's instances' PM windows, with their afCmd.
fn instances() -> Vec<(u32, u32)> {
    let Some(r) = registry() else { return Vec::new() };
    r.slots.iter().filter(|s| alive(s[0])).map(|s| (s[0], s[1])).collect()
}

/// Is any monitor watching for `mf`? (Cheap: most DDE has none.)
fn monitoring(mf: u32) -> bool {
    let Some(r) = registry() else { return false };
    r.slots.iter().any(|s| s[0] != 0 && is_monitor(s[1]) && s[1] & mf != 0 && alive(s[0]))
}

/// Post one of DDEML's messages to an instance window of any process,
/// with `bytes` in a giveable block (lParam) the receiver frees.
fn give_post(pm: u32, m: u32, wp: usize, bytes: &[u8]) -> bool {
    let mut p: *mut u8 = core::ptr::null_mut();
    let fl = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE;
    if unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), bytes.len().max(1) as u32, fl) } != 0 {
        return false;
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    let (me, them) = (crate::foreign::this_pid(), dde::window_pid(pm));
    if them != me && unsafe { DosGiveSharedMem(p, them, os2::PAG_READ | os2::PAG_WRITE) } != 0 {
        unsafe { os2::DosFreeMem(p) };
        return false;
    }
    let ok = unsafe { crate::pm::WinPostMsg(pm, dde::W16X | m, wp as u32, p as u32) } != 0;
    if them != me || !ok {
        unsafe { os2::DosFreeMem(p) };
    }
    ok
}

/// A MON*STRUCT in WIN16's form being made.
struct Mon {
    b: Vec<u8>,
    /// Atoms made for its string handles (let go once it is sent).
    atoms: Vec<u16>,
}

impl Mon {
    fn new(cb: u16) -> Mon {
        Mon { b: cb.to_le_bytes().to_vec(), atoms: Vec::new() }
    }
    fn w(&mut self, x: u16) -> &mut Mon {
        self.b.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn l(&mut self, x: usize) -> &mut Mon {
        self.b.extend_from_slice(&x.to_le_bytes());
        self
    }
    /// A string handle: its atom.
    fn s(&mut self, h: u32) -> &mut Mon {
        let a = atom_of(h);
        if a != 0 {
            self.atoms.push(a);
        }
        self.l(a as usize)
    }
}

fn now() -> u32 {
    unsafe { crate::pm::WinGetCurrentTime(crate::hab()) }
}

/// Where the string handles of each MON*STRUCT (WIN16's form) are.
fn hsz_fields(mf: u32) -> &'static [usize] {
    match mf {
        MF_CALLBACKS => &[22, 26],
        MF_CONV => &[10, 14],
        MF_LINKS => &[12, 16, 20],
        _ => &[],
    }
}

fn add_atom_ref(a: u16) -> u16 {
    let n = atom_name(a);
    if n.is_empty() {
        return 0;
    }
    let z = crate::z(&n);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) as u16 }
}

fn release(b: &[u8], fields: &[usize], held: u32) {
    for (k, &at) in fields.iter().enumerate() {
        if held & 1 << k != 0 && at + 2 <= b.len() {
            delete_atom(u16::from_le_bytes([b[at], b[at + 1]]));
        }
    }
}

/// Report an event to the monitors that asked for `mf` (the structure
/// is made only when one did); `pms`: a message's PM windows of hwndTo
/// and wParam.
fn monitor_with(mf: u32, pms: Option<(u32, u32)>, make: impl FnOnce() -> Mon) {
    if crate::kern::host().is_some() || !monitoring(mf) {
        return;
    }
    let mon = make();
    let mut bytes = mon.b;
    let cb = bytes.len();
    bytes[0..2].copy_from_slice(&(cb as u16).to_le_bytes());
    let (to, wp) = pms.unwrap_or((0, 0));
    bytes.extend_from_slice(&crate::foreign::this_pid().to_le_bytes());
    bytes.extend_from_slice(&to.to_le_bytes());
    bytes.extend_from_slice(&wp.to_le_bytes());
    if pms.is_some() {
        // A message: which of lParam's words are atoms the monitor holds.
        bytes.extend_from_slice(&0u32.to_le_bytes());
    }
    let fields = hsz_fields((mf as usize) as u32);
    let lp_words = if pms.is_some() { lparam_atoms(mf, &bytes) } else { 0 };
    for (pm, fl) in instances() {
        if !is_monitor(fl) || fl & mf == 0 {
            continue;
        }
        // The monitor holds the strings until it has seen them.
        let mut held = 0u32;
        for (k, &at) in fields.iter().enumerate() {
            let a = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            if a >= 0xc000 && add_atom_ref(a) != 0 {
                held |= 1 << k;
            }
        }
        if !fields.is_empty() {
            bytes[cb + 4..cb + 8].copy_from_slice(&held.to_le_bytes());
        }
        let mut lp_held = 0u32;
        for k in 0..2 {
            let at = 14 + 2 * k;
            if lp_words & 1 << k != 0 && add_atom_ref(u16::from_le_bytes([bytes[at], bytes[at + 1]])) != 0 {
                lp_held |= 1 << k;
            }
        }
        if pms.is_some() {
            bytes[cb + 12..cb + 16].copy_from_slice(&lp_held.to_le_bytes());
        }
        if !give_post(pm, WM_DDEML_MONITOR, (mf >> 24) as usize, &bytes) {
            release(&bytes, fields, held);
            release(&bytes, &[14, 16], lp_held);
        }
    }
    for a in mon.atoms {
        delete_atom(a);
    }
}

/// A MONMSGSTRUCT's (WIN16's form) lParam words that may be atoms (bit 0
/// the low word, 1 the high): WM_DDE_INITIATE's application and topic
/// (and those of the ACK sent in answer), an item; those that are.
fn lparam_atoms(mf: u32, b: &[u8]) -> u32 {
    let w = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let may = match w(10) as u32 {
        WM_DDE_INITIATE => 3,
        WM_DDE_ACK if mf == MF_SENDMSGS => 3,
        WM_DDE_ACK | WM_DDE_REQUEST | WM_DDE_UNADVISE | WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE => 2,
        _ => 0,
    };
    (0..2).filter(|&k| may & 1 << k != 0 && w(14 + 2 * k) >= 0xc000 && !atom_name(w(14 + 2 * k)).is_empty()).fold(0, |m, k| m | 1 << k)
}

/// MF_HSZ_INFO: a string handle made, kept or freed.
fn monitor_hsz(action: u16, h: u32) {
    monitor_with(MF_HSZ_INFO, None, || {
        let name = str_of(h).map(|s| s.name.clone()).unwrap_or_default();
        // MONHSZSTRUCT: cb, fsAction, dwTime, hsz, hTask, wReserved, str.
        let mut m = Mon::new(0);
        m.w(action).l(now() as usize).l(h as usize).w(0).w(0);
        m.b.extend_from_slice(&name);
        m.b.push(0);
        m
    });
}

/// MF_SENDMSGS, MF_POSTMSGS: a DDE message sent or posted (user32.rs).
pub fn monitor_msg(posted: bool, to: u32, m: u32, wp: usize, lp: usize) {
    let m = m & 0xffff;
    if !(WM_DDE_INITIATE..=WM_DDE_EXECUTE).contains(&m) {
        return;
    }
    let broadcast = to == 0xffff || to == 0xffff_ffff;
    let pms = (if broadcast { 0xffff } else { dde::pm_of(to) }, dde::pm_of(wp as u32));
    monitor_with(if posted { MF_POSTMSGS } else { MF_SENDMSGS }, Some(pms), || {
        // A packed lParam as its two words.
        let lp = if posted && matches!(m, WM_DDE_ACK | WM_DDE_DATA | WM_DDE_POKE | WM_DDE_ADVISE) {
            let (lo, hi) = crate::user2::unpack_dde(m, lp);
            lo & 0xffff | hi << 16
        } else {
            lp
        };
        // MONMSGSTRUCT: cb, hwndTo, dwTime, hTask, wMsg, wParam, lParam.
        let mut b = Mon::new(0);
        b.w(if broadcast { 0xffff } else { to as u16 }).l(now() as usize).w(0).w(m as u16).w(wp as u16).l(lp);
        b
    });
}

/// MF_ERRORS.
fn monitor_error(e: u32) {
    monitor_with(MF_ERRORS, None, || {
        // MONERRSTRUCT: cb, wLastError, dwTime, hTask.
        let mut b = Mon::new(0);
        b.w(e as u16).l(now() as usize).w(0);
        b
    });
}

/// MF_CALLBACKS: an instance's callback ran.
#[allow(clippy::too_many_arguments)]
fn monitor_callback(ty: u32, fmt: u32, hconv: u32, hsz1: u32, hsz2: u32, data: u32, d1: usize, d2: usize, ret: usize) {
    monitor_with(MF_CALLBACKS, None, || {
        // MONCBSTRUCT: cb, wReserved, dwTime, hTask, dwRet, wType, wFmt,
        // hConv, hsz1, hsz2, hData, dwData1, dwData2.
        let mut b = Mon::new(0);
        b.w(0).l(now() as usize).w(0).l(ret).w(ty as u16).w(fmt as u16).l(hconv as usize).s(hsz1).s(hsz2).l(data as usize).l(d1).l(d2);
        b
    });
}

/// A conversation's (client, server) handles for the monitors: another
/// process's side is its window's PM window (as WIN16's DDEML names a
/// server conversation).
fn handles(c: &Conv) -> (u32, u32) {
    let other = match &c.remote {
        Some(r) => dde::pm_of(r.partner),
        None => c.partner,
    };
    let own = match &c.remote {
        // (WIN16's client knows our server conversation by its window.)
        Some(r) if !c.client => dde::pm_of(r.wnd as u32),
        _ => c.h,
    };
    if c.client { (own, other) } else { (other, own) }
}

/// Does this side of a conversation tell the monitors about it? The
/// client does; a server when its client is no DDEML client.
fn reports(c: &Conv) -> bool {
    c.client || c.remote.as_ref().is_some_and(|r| !is_ddeml_window(dde::pm_of(r.partner)))
}

/// MF_CONV: a conversation made or ended.
fn monitor_conv(hc: u32, connect: bool) {
    let Some(c) = conv(hc) else { return };
    if !reports(c) {
        return;
    }
    let (svc, topic, (client, server)) = (c.service, c.topic, handles(c));
    monitor_with(MF_CONV, None, || {
        // MONCONVSTRUCT: cb, fConnect, dwTime, hTask, hszSvc, hszTopic,
        // hConvClient, hConvServer.
        let mut b = Mon::new(0);
        b.w(connect as u16).l(now() as usize).w(0).s(svc).s(topic).l(client as usize).l(server as usize);
        b
    });
}

/// MF_LINKS: an advise loop started or stopped.
fn monitor_link(hc: u32, item: u32, fmt: u32, nodata: bool, established: bool) {
    let Some(c) = conv(hc) else { return };
    if !reports(c) {
        return;
    }
    let (svc, topic, server, (client_h, server_h)) = (c.service, c.topic, !c.client, handles(c));
    monitor_with(MF_LINKS, None, || {
        // MONLINKSTRUCT: cb, dwTime, hTask, fEstablished, fNoData, hszSvc,
        // hszTopic, hszItem, wFmt, fServer, hConvServer, hConvClient.
        let mut b = Mon::new(0);
        b.l(now() as usize).w(0).w(established as u16).w(nodata as u16).s(svc).s(topic).s(item).w(fmt as u16).w(server as u16).l(server_h as usize).l(client_h as usize);
        b
    });
}

/// A WM_DDEML_MONITOR at a monitor's window: Win32's MON*STRUCT for
/// XTYP_MONITOR.
fn monitor_event(h: u16, mf: usize, p: *mut u8) {
    if p.is_null() {
        return;
    }
    let cb = unsafe { (p as *const u16).read_unaligned() } as usize;
    let b = unsafe { core::slice::from_raw_parts(p, cb.max(2)) }.to_vec();
    let tail = |i: usize| unsafe { (p.add(cb + 4 * i) as *const u32).read_unaligned() };
    let msg = ((mf as u32) << 24) & (((MF_SENDMSGS | MF_POSTMSGS)) as usize) as u32 != 0;
    let (from, to, wpm, t3) = (tail(0), tail(1), tail(2), if msg { tail(3) } else { 0 });
    unsafe { os2::DosFreeMem(p) };
    let mf = (mf as u32) << 24;
    let fields = hsz_fields(mf as u32);
    let held = if fields.is_empty() { 0 } else { to };
    // A message's lParam atoms held for us.
    let lp_held = t3;
    let w = |at: usize| if at + 2 <= b.len() { u16::from_le_bytes([b[at], b[at + 1]]) as u32 } else { 0 };
    let l = |at: usize| if at + 4 <= b.len() { u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) } else { 0 };
    let mut made = Vec::new();
    let mut hsz = |at: usize| {
        let h = hsz_of_atom(w(at) as u16);
        if h != 0 {
            made.push(h);
        }
        h
    };
    let own = from == crate::foreign::this_pid();
    let mut o: Vec<u32> = alloc::vec![0];
    match mf {
        MF_HSZ_INFO => {
            o.extend([w(2), l(4), l(8), from]);
        }
        MF_SENDMSGS | MF_POSTMSGS => {
            // (A PM message's report has no HWND: its PM windows name them.)
            let hwnd = |v: u32, pm: u32| if v == 0xffff || pm == 0 || (own && v != 0) { v } else if pm == 0xffff { 0xffff } else { dde::hwnd_for(pm) };
            let lp = l(14);
            // ..., DDEML_MSG_HOOK_DATA: uiLo, uiHi, cbData, Data[8].
            o.extend([hwnd(w(2), to), l(4), from, w(10), hwnd(w(12), wpm), lp, lp & 0xffff, lp >> 16, 0]);
            o.extend([0; 8]);
        }
        MF_CALLBACKS => {
            // ..., CONVCONTEXT, cbData, Data[8].
            o.extend([l(4), from, l(10), w(14), w(16), l(18), hsz(22), hsz(26), l(30), l(34), l(38)]);
            o.extend([0; CC / 4 + 1 + 8]);
        }
        MF_CONV => o.extend([w(2), l(4), from, hsz(10), hsz(14), l(18), l(22)]),
        MF_LINKS => o.extend([l(2), from, w(8), w(10), hsz(12), hsz(16), hsz(20), w(24), w(26), l(28), l(32)]),
        MF_ERRORS => o.extend([w(2), l(4), from]),
        _ => {}
    }
    let mut bytes: Vec<u8> = o.iter().flat_map(|v| v.to_le_bytes()).collect();
    if mf == (MF_HSZ_INFO as usize) as u32 {
        bytes.extend_from_slice(unsafe { crate::cstr(b.as_ptr().add(16.min(b.len()))) });
        bytes.push(0);
    }
    let n = bytes.len() as u32;
    bytes[0..4].copy_from_slice(&n.to_le_bytes());
    if let Some(id) = st().insts.iter().find(|i| i.wnd == h && is_monitor(i.flags)).map(|i| i.id) {
        let d = new_data(bytes, 0, 0, false);
        callback(id, XTYP_MONITOR, 0, 0, 0, 0, d, 0, mf as usize);
        free_data(d);
    }
    for h in made {
        free_hsz(h);
    }
    release(&b, fields, held);
    release(&b, &[14, 16], lp_held);
}

/// The instance-specific name of a service (XTYP_REGISTER's hsz2):
/// "NAME(0xHHHHHHHH)" with the instance's window's PM window.
fn instance_name(svc: u32, w: u16) -> u32 {
    let mut n = str_of(svc).map(|s| s.name.clone()).unwrap_or_default();
    n.extend_from_slice(alloc::format!("(0x{:08x})", dde::pm_of(w as u32)).as_bytes());
    make_str(n)
}

/// A WM_DDEML_REGISTER at an instance's window.
fn registered(h: u16, register: bool, p: *mut u8) {
    if p.is_null() {
        return;
    }
    let (a, s) = unsafe { ((p as *const u16).read_unaligned(), (p as *const u16).add(1).read_unaligned()) };
    unsafe { os2::DosFreeMem(p) };
    let skip = if register { CBF_SKIP_REGISTRATIONS } else { CBF_SKIP_UNREGISTRATIONS };
    if let Some(id) = st().insts.iter().find(|i| i.wnd == h && !is_monitor(i.flags) && i.flags & skip == 0).map(|i| i.id) {
        let (svc, spec) = (hsz_of_atom(a), hsz_of_atom(s));
        callback(id, if register { XTYP_REGISTER } else { XTYP_UNREGISTER }, 0, 0, svc, spec, 0, 0, 0);
        free_hsz(svc);
        free_hsz(spec);
    }
    delete_atom(a);
    delete_atom(s);
}

// ---- Callbacks held (DdeEnableCallback, CBR_BLOCK) ----
//
// A conversation whose callbacks are disabled (EC_DISABLE), or whose
// callback answered CBR_BLOCK, holds what would call it: another
// process's messages (its client's requests, pokes, executes, advises;
// its server's advise data), this process's partner's transactions,
// advise requests and data, XTYP_XACT_COMPLETE. EC_ENABLEALL runs them
// in order from the message loop (EC_ENABLEONE one of them, then holds
// again); a synchronous transaction waits for its server meanwhile.

const WM_DDEML_REPLAY: u32 = 0x03ec;
const EC_ENABLEALL: u32 = 0;
const EC_ENABLEONE: u32 = 0x0080;
const EC_DISABLE: u32 = 0x0008;
const EC_QUERYWAITING: u32 = 2;
const DMLERR_UNFOUND_QUEUE_ID: u32 = 0x4011;

fn inst_blocked(id: u32) -> u8 {
    inst(id).is_some_and(|i| i.blocked) as u8
}

/// Must what would call the conversation's callback wait?
fn is_blocked(hc: u32) -> bool {
    conv(hc).is_some_and(|c| c.blocked == 1 || !c.queue.is_empty())
}

/// Hold something (first: a callback blocked it, and the conversation).
fn hold(hc: u32, h: Held, front: bool) {
    let Some(c) = conv(hc) else { return };
    if front {
        c.queue.push_front(h);
        c.blocked = 1;
    } else {
        c.queue.push_back(h);
    }
}

/// Run it now, or hold it behind what is held.
fn deliver_held(hc: u32, h: Held) {
    if is_blocked(hc) {
        hold(hc, h, false);
    } else {
        run_held(hc, h);
    }
}

/// Does another process's message at this conversation call its
/// callback (so that it waits while they are held)?
fn holds(c: &Conv, m: u32, lp: usize) -> bool {
    match (c.client, m) {
        (_, WM_DDE_TERMINATE) | (false, WM_DDE_ACK) | (true, WM_DDE_ACK) => false,
        // A client's: advise data (answers complete as Held::Complete).
        (true, WM_DDE_DATA) => {
            let (g, _) = crate::user2::unpack_dde(m, lp);
            g == 0 || dde::block_flags(g) & dde::F_RESPONSE == 0
        }
        (true, _) => false,
        (false, _) => true,
    }
}

/// A WM_DDE_* message at one of our conversations.
fn conv_message(hc: u32, m: u32, lp: usize) {
    let Some(c) = conv(hc) else { return };
    if holds(c, m, lp) {
        deliver_held(hc, Held::Msg(m, lp));
    } else {
        run_message(hc, m, lp);
    }
}

fn run_message(hc: u32, m: u32, lp: usize) -> bool {
    if conv(hc).is_some_and(|c| c.client) { client_message(hc, m, lp) } else { server_message(hc, m, lp) }
}

/// Do what was held (its callback's CBR_BLOCK holds it again, first):
/// false if blocked again.
fn run_held(hc: u32, h: Held) -> bool {
    let one = conv(hc).is_some_and(|c| c.blocked == 2);
    let ok = match h {
        Held::Msg(m, lp) => {
            let ok = run_message(hc, m, lp as usize);
            if !ok {
                hold(hc, Held::Msg(m, lp), true);
            }
            ok
        }
        Held::Xact { client, item, fmt, ty, bytes, id } => match transact(client, item, fmt, ty, bytes.clone()) {
            None => {
                hold(hc, Held::Xact { client, item, fmt, ty, bytes, id }, true);
                false
            }
            Some(r) => {
                let request = ty & !(XTYPF_NODATA | XTYPF_ACKREQ) == XTYP_REQUEST;
                let status = if r != 0 { DDE_FACK } else { 0 };
                deliver_held(client, Held::Complete(fmt, item, if request { r } else { 0 }, id, status));
                true
            }
        },
        Held::AdvReq(it, fmt, fl) => {
            // (Held, it comes after the call: none left.)
            advise_one(hc, it, fmt, fl, 0);
            !is_blocked(hc) || conv(hc).is_some_and(|c| c.blocked != 1)
        }
        Held::AdvData(it, fmt, data) => {
            let Some(c) = conv(hc) else { return true };
            let (id, topic) = (c.inst, c.topic);
            let d = data.as_ref().map_or(0, |b| new_data(b.clone(), it, fmt, false));
            let r = callback(id, XTYP_ADVDATA, fmt, hc, topic, it, d, 0, 0);
            if d != 0 {
                free_data(d);
            }
            if r == CBR_BLOCK {
                hold(hc, Held::AdvData(it, fmt, data), true);
                false
            } else {
                true
            }
        }
        Held::Complete(fmt, item, data, xid, status) => {
            let Some(c) = conv(hc) else { return true };
            let (id, topic) = (c.inst, c.topic);
            callback(id, XTYP_XACT_COMPLETE, fmt, hc, topic, item, data, xid as usize, status as usize);
            if data > 1 {
                free_data(data);
            }
            true
        }
    };
    if ok
        && one
        && let Some(c) = conv(hc)
    {
        c.blocked = 1;
    }
    ok
}

/// WM_DDEML_REPLAY: a conversation's held things, while its callbacks
/// are enabled.
fn replay(hc: u32) {
    loop {
        let Some(c) = conv(hc) else { return };
        if c.blocked == 1 {
            return;
        }
        let Some(h) = c.queue.pop_front() else { return };
        if !run_held(hc, h) {
            return;
        }
    }
}

/// DdeAbandonTransaction(inst, hconv, id): an asynchronous transaction
/// (all of the conversation's for 0, every conversation's of the
/// instance for no conversation) is forgotten: no XTYP_XACT_COMPLETE.
fn abandon(id: u32, h: u32, x: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    let clients: Vec<u32> = if h == 0 { st().convs.iter().flatten().filter(|c| c.inst == id && c.client).map(|c| c.h).collect() } else { alloc::vec![h] };
    let mut found = false;
    for hc in clients {
        let Some(c) = conv(hc) else { continue };
        let partner = c.partner;
        if let Some(r) = c.remote.as_mut() {
            for t in r.xacts.iter_mut().filter(|t| t.asynchronous && !t.abandoned && (x == 0 || t.id == x)) {
                t.abandoned = true;
                found = true;
            }
        }
        // Held at our server, or its completion held at us.
        let mine = |q: &Held| matches!(q, Held::Xact { client, id: i, .. } if *client == hc && (x == 0 || *i == x));
        if let Some(s) = conv(partner).filter(|_| c_local(hc)) {
            let n = s.queue.len();
            s.queue.retain(|q| !mine(q));
            found |= s.queue.len() != n;
        }
        if let Some(c) = conv(hc) {
            let gone: Vec<u32> = c.queue.iter().filter_map(|q| match q {
                Held::Complete(_, _, d, i, _) if x == 0 || *i == x => Some(*d),
                _ => None,
            }).collect();
            c.queue.retain(|q| !matches!(q, Held::Complete(_, _, _, i, _) if x == 0 || *i == x));
            found |= !gone.is_empty();
            for d in gone.into_iter().filter(|&d| d > 1) {
                free_data(d);
            }
        }
    }
    if !found && h != 0 && x != 0 {
        set_error(id, DMLERR_UNFOUND_QUEUE_ID);
        return 0;
    }
    1
}

/// Is a conversation between this process's instances?
fn c_local(hc: u32) -> bool {
    conv(hc).is_some_and(|c| c.remote.is_none())
}

/// PMDDEML's system hooks for a monitor of ours that wants messages
/// (MF_SENDMSGS, MF_POSTMSGS): PM programs' own DDE messages then reach
/// it too (PMDDEML's Rs2DdeWinHooks, ordinal 200). `hooked`: the
/// instances that have them set.
fn pm_hooks(id: u32, want: bool, hooked: &mut Vec<u32>) {
    if want == hooked.contains(&id) {
        return;
    }
    static F: crate::Global<usize> = crate::Global::new(0);
    if *F.get() == 0 {
        let (mut m, mut f) = (0u32, 0usize);
        let mut fail = [0u8; 16];
        unsafe {
            if os2::DosLoadModule(fail.as_mut_ptr(), fail.len() as u32, b"PMDDEML\0".as_ptr(), &mut m) != 0 || os2::DosQueryProcAddr(m, 200, core::ptr::null(), &mut f) != 0 {
                return;
            }
        }
        *F.get() = f;
    }
    let f: extern "C" fn(u32) -> u32 = unsafe { core::mem::transmute(*F.get()) };
    if f(want as u32) != 0 || !want {
        if want {
            hooked.push(id);
        } else {
            hooked.retain(|&x| x != id);
        }
    }
}
