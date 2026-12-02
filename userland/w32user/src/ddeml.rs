//! DDEML (DdeInitialize, DdeNameService, DdeConnect,
//! DdeClientTransaction, DdePostAdvise, string and data handles...).
//!
//! Between the DDEML instances of this process a client's transaction
//! calls the server instance's callback directly and gives the result
//! back, as Windows' DDEML would after its WM_DDE_* exchange;
//! asynchronous transactions (TIMEOUT_ASYNC) are done at once and
//! completed with XTYP_XACT_COMPLETE before they return.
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

fn rd(p: u32, o: u32) -> u32 {
    crate::rd32(p, o)
}

fn wr(p: u32, o: u32, v: u32) {
    crate::wr32(p, o, v)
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
    callback: u32,
    flags: u32,
    wide: bool,
    services: Vec<u32>,
    /// DNS_FILTERON (4, the default): only registered services connect.
    filter: bool,
    last_error: u32,
    /// The window that answers WM_DDE_INITIATE and has the instance's
    /// client conversations with other processes.
    wnd: u16,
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
    user: u32,
    list: u32,
    /// A client's advise links: (item, format, flags); a server's in a
    /// conversation with another process (its items' handles kept).
    links: Vec<(u32, u32, u32)>,
    ctx: [u8; CC],
    /// A conversation in WM_DDE_* messages (with another process).
    remote: Option<Remote>,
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
fn callback(i: u32, ty: u32, fmt: u32, hconv: u32, a: u32, b: u32, data: u32, d1: u32, d2: u32) -> u32 {
    let Some(x) = inst(i) else { return 0 };
    if x.callback == 0 {
        return 0;
    }
    crate::call_n(x.callback, &[ty, fmt, hconv, a, b, data, d1, d2])
}

// ---- Instances ----

/// DdeInitialize(A/W)(&idInst, callback, afCmd, 0): a new instance (or
/// the flags of one, when idInst is set).
fn initialize(p: u32, f: u32, cmd: u32, wide: bool) -> u32 {
    if p == 0 {
        return DMLERR_INVALIDPARAMETER;
    }
    let id = rd(p, 0);
    if id != 0 {
        return match inst(id) {
            Some(i) => {
                i.flags = cmd;
                DMLERR_NO_ERROR
            }
            None => DMLERR_INVALIDPARAMETER,
        };
    }
    let w = make_window();
    let s = st();
    let id = s.next_inst;
    s.next_inst += 1;
    s.insts.push(Inst { id, callback: f, flags: cmd, wide, services: Vec::new(), filter: true, last_error: 0, wnd: w });
    wr(p, 0, id);
    DMLERR_NO_ERROR
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeInitializeA(p: u32, f: u32, cmd: u32, _r: u32) -> u32 {
    initialize(p, f, cmd, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeInitializeW(p: u32, f: u32, cmd: u32, _r: u32) -> u32 {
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
pub extern "stdcall" fn DdeCreateStringHandleA(id: u32, s: u32, _cp: i32) -> u32 {
    if inst(id).is_none() || s == 0 {
        return 0;
    }
    make_str(unsafe { crate::cstr(s as *const u8) }.to_vec())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeCreateStringHandleW(id: u32, s: u32, _cp: i32) -> u32 {
    if inst(id).is_none() || s == 0 {
        return 0;
    }
    make_str(crate::narrow(unsafe { crate::wstr(s as *const u16) }))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeFreeStringHandle(_id: u32, h: u32) -> i32 {
    let Some(s) = str_of(h) else { return 0 };
    s.refs -= 1;
    if s.refs == 0 {
        st().strs[(h - HSZ_BASE) as usize] = None;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeKeepStringHandle(_id: u32, h: u32) -> i32 {
    match str_of(h) {
        Some(s) => {
            s.refs += 1;
            1
        }
        None => 0,
    }
}

/// DdeQueryString(A/W)(inst, hsz, buffer, max, codepage): the length
/// (without the NUL); with no buffer, just the length.
fn query_string(h: u32, buf: u32, max: u32, wide: bool) -> u32 {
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
pub extern "stdcall" fn DdeQueryStringA(_id: u32, h: u32, buf: u32, max: u32, _cp: i32) -> u32 {
    query_string(h, buf, max, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryStringW(_id: u32, h: u32, buf: u32, max: u32, _cp: i32) -> u32 {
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
pub extern "stdcall" fn DdeCreateDataHandle(id: u32, src: *const u8, n: u32, off: u32, item: u32, fmt: u32, fl: u32) -> u32 {
    if inst(id).is_none() {
        return 0;
    }
    let mut b = alloc::vec![0u8; (off + n) as usize];
    if !src.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(src, b.as_mut_ptr().add(off as usize), n as usize) };
    }
    new_data(b, item, fmt, fl & HDATA_APPOWNED != 0)
}

/// DdeAddData(h, src, n, offset): into the block (grown as needed).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeAddData(h: u32, src: *const u8, n: u32, off: u32) -> u32 {
    let Some(d) = data(h) else { return 0 };
    let end = (off + n) as usize;
    if d.bytes.len() < end {
        d.bytes.resize(end, 0);
    }
    if !src.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(src, d.bytes.as_mut_ptr().add(off as usize), n as usize) };
    }
    h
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
pub extern "stdcall" fn DdeAccessData(h: u32, size: u32) -> u32 {
    let Some(d) = data(h) else { return 0 };
    if size != 0 {
        wr(size, 0, d.bytes.len() as u32);
    }
    d.bytes.as_ptr() as u32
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

/// XTYP_REGISTER or XTYP_UNREGISTER to the other instances.
fn announce(from: u32, ty: u32, svc: u32) {
    let skip = if ty == XTYP_REGISTER { CBF_SKIP_REGISTRATIONS } else { CBF_SKIP_UNREGISTRATIONS };
    let others: Vec<u32> = st().insts.iter().filter(|i| i.id != from && i.flags & skip == 0).map(|i| i.id).collect();
    for o in others {
        callback(o, ty, 0, 0, svc, svc, 0, 0, 0);
    }
}

/// DdeNameService(inst, service, 0, DNS_REGISTER 1 / DNS_UNREGISTER 2
/// / DNS_FILTERON 4 / DNS_FILTEROFF 8).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeNameService(id: u32, svc: u32, _r: u32, cmd: u32) -> u32 {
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
            DdeKeepStringHandle(id, svc);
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
            DdeFreeStringHandle(id, s);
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
        .filter(|i| i.id != client && i.flags & APPCMD_CLIENTONLY == 0 && i.flags & CBF_FAIL_CONNECTIONS == 0)
        .filter(|i| svc == 0 || i.services.contains(&svc) || (!i.filter && i.flags & APPCMD_FILTERINITS == 0))
        .map(|i| i.id)
        .collect()
}

/// A conversation between `client` and `server` on (svc, topic): the
/// client's handle.
fn pair(client: u32, server: u32, svc: u32, topic: u32, cc: u32, list: u32) -> u32 {
    let mut ctx = [0u8; CC];
    if cc != 0 {
        let n = (rd(cc, 0) as usize).clamp(4, CC);
        unsafe { core::ptr::copy_nonoverlapping(cc as *const u8, ctx.as_mut_ptr(), n) };
    }
    let c = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: client, partner: 0, service: svc, topic, client: true, connected: true, user: 0, list, links: Vec::new(), ctx, remote: None }) as u32;
    let s = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: server, partner: c, service: svc, topic, client: false, connected: true, user: 0, list: 0, links: Vec::new(), ctx, remote: None }) as u32;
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
    if inst(server).is_some_and(|i| i.flags & CBF_SKIP_CONNECT_CONFIRMS == 0) {
        callback(server, XTYP_CONNECT_CONFIRM, 0, s, topic, svc, 0, 0, (server == client) as u32);
    }
    c
}

/// A server's services for a wildcard connect: its answer to
/// XTYP_WILDCONNECT (HSZPAIRs), else its registered services with the
/// topic asked for.
fn wild_pairs(server: u32, svc: u32, topic: u32, cc: u32, same: bool) -> Vec<(u32, u32)> {
    let h = callback(server, XTYP_WILDCONNECT, 0, 0, topic, svc, 0, cc, same as u32);
    if h != 0 && h != CBR_BLOCK {
        if let Some((b, _, _)) = take_data(h) {
            return b.chunks_exact(8).map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]), u32::from_le_bytes([c[4], c[5], c[6], c[7]]))).take_while(|p| p.0 != 0 || p.1 != 0).collect();
        }
    }
    Vec::new()
}

/// Connect `client` to the servers of (svc, topic): one (DdeConnect) or
/// all (DdeConnectList).
fn connect(client: u32, svc: u32, topic: u32, cc: u32, all: bool, list: u32) -> Vec<u32> {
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
        let r = callback(server, XTYP_CONNECT, 0, 0, topic, svc, 0, cc, same as u32);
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
pub extern "stdcall" fn DdeConnect(id: u32, svc: u32, topic: u32, cc: u32) -> u32 {
    if inst(id).is_none() {
        return 0;
    }
    match connect(id, svc, topic, cc, false, 0).first() {
        Some(&c) => c,
        None => {
            set_error(id, DMLERR_NO_CONV_ESTABLISHED);
            0
        }
    }
}

/// DdeConnectList(inst, service, topic, list to add to, CONVCONTEXT).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeConnectList(id: u32, svc: u32, topic: u32, old: u32, cc: u32) -> u32 {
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
    lh
}

fn list(h: u32) -> Option<&'static mut Vec<u32>> {
    st().lists.get_mut(h.checked_sub(HLIST_BASE)? as usize)?.as_mut()
}

/// DdeQueryNextServer(list, previous): the conversation after it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryNextServer(l: u32, prev: u32) -> u32 {
    let Some(v) = list(l) else { return 0 };
    let live: Vec<u32> = v.iter().copied().filter(|&c| conv(c).is_some()).collect();
    if prev == 0 {
        return live.first().copied().unwrap_or(0);
    }
    live.iter().position(|&c| c == prev).and_then(|i| live.get(i + 1).copied()).unwrap_or(0)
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
pub extern "stdcall" fn DdeReconnect(h: u32) -> u32 {
    let Some(c) = conv(h) else { return 0 };
    if c.connected {
        return h;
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
                transact(h, item, fmt, ty, Vec::new());
            }
        }
    }
    h
}

/// DdeQueryConvInfo(hconv, transaction, CONVINFO): cb, hUser, the
/// partner, its service, the service asked for, the topic, the item,
/// format, type, status (ST_CONNECTED 1, ST_CLIENT 0x10, ST_ISSELF
/// 0x100), state (XST_CONNECTED 2), last error, the list, the
/// CONVCONTEXT, the windows (a conversation in messages'). Its cb
/// comes back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryConvInfo(h: u32, _x: u32, p: u32) -> u32 {
    let Some(c) = conv(h) else { return 0 };
    if p == 0 {
        return 0;
    }
    let cb = rd(p, 0).min(96);
    let self_ = conv(c.partner).is_some_and(|q| q.inst == c.inst);
    let status = (c.connected as u32) | if c.client { 0x10 } else { 0 } | if self_ { 0x100 } else { 0 };
    let v = [cb, c.user, c.partner, c.service, c.service, c.topic, 0, 0, 0, status, if c.connected { 2 } else { 0 }, 0, c.list];
    let mut b = Vec::with_capacity(96);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.extend_from_slice(&c.ctx);
    let (w, pw) = c.remote.as_ref().map_or((0, 0), |r| (r.wnd as u32, r.partner));
    b.extend_from_slice(&w.to_le_bytes());
    b.extend_from_slice(&pw.to_le_bytes());
    let n = (cb as usize).min(b.len());
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, n) };
    cb
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeSetUserHandle(h: u32, _x: u32, u: u32) -> i32 {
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
fn transact(h: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>) -> u32 {
    let Some(c) = conv(h) else { return 0 };
    let (client, partner, topic) = (c.inst, c.partner, c.topic);
    if !c.connected || !c.client {
        set_error(client, DMLERR_NO_CONV_ESTABLISHED);
        return 0;
    }
    let Some(server) = conv(partner).map(|p| p.inst) else { return 0 };
    let sflags = inst(server).map_or(0, |i| i.flags);
    let fail = |f: u32| sflags & f != 0;
    let r = match ty & !(XTYPF_NODATA | XTYPF_ACKREQ) {
        XTYP_REQUEST if !fail(CBF_FAIL_REQUESTS) => {
            let d = callback(server, XTYP_REQUEST, fmt, partner, topic, item, 0, 0, 0);
            match (d != 0 && d != CBR_BLOCK).then(|| take_data(d)).flatten() {
                Some((b, _, f)) => new_data(b, item, if f != 0 { f } else { fmt }, false),
                None => 0,
            }
        }
        XTYP_POKE if !fail(CBF_FAIL_POKES) => {
            let d = new_data(bytes, item, fmt, false);
            let a = callback(server, XTYP_POKE, fmt, partner, topic, item, d, 0, 0);
            free_data(d);
            (a & DDE_FACK != 0) as u32
        }
        XTYP_EXECUTE if !fail(CBF_FAIL_EXECUTES) => {
            let d = new_data(bytes, 0, fmt, false);
            let a = callback(server, XTYP_EXECUTE, 0, partner, topic, 0, d, 0, 0);
            free_data(d);
            (a & DDE_FACK != 0) as u32
        }
        XTYP_ADVSTART if !fail(CBF_FAIL_ADVISES) => {
            let ok = callback(server, XTYP_ADVSTART, fmt, partner, topic, item, 0, 0, 0) != 0;
            if ok && let Some(c) = conv(h) {
                c.links.retain(|l| !(l.0 == item && l.1 == fmt));
                c.links.push((item, fmt, ty));
            }
            ok as u32
        }
        XTYP_ADVSTOP => {
            if let Some(c) = conv(h) {
                c.links.retain(|l| !(l.0 == item && l.1 == fmt));
            }
            callback(server, XTYP_ADVSTOP, fmt, partner, topic, item, 0, 0, 0);
            1
        }
        _ => 0,
    };
    if r == 0 {
        set_error(client, DMLERR_NOTPROCESSED);
    }
    r
}

/// DdeClientTransaction(data, n, hconv, item, format, type, timeout,
/// &result): n -1 means `data` is a data handle.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeClientTransaction(p: *const u8, n: u32, h: u32, item: u32, fmt: u32, ty: u32, timeout: u32, res: u32) -> u32 {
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
        return client_transaction(h, item, fmt, ty, bytes, timeout, res);
    }
    let r = transact(h, item, fmt, ty, bytes);
    if timeout == 0xffff_ffff {
        // TIMEOUT_ASYNC: the transaction's ID, then its completion.
        let id = {
            let s = st();
            let x = s.next_xact;
            s.next_xact += 1;
            x
        };
        if res != 0 {
            wr(res, 0, id);
        }
        let (client, topic) = conv(h).map_or((0, 0), |c| (c.inst, c.topic));
        callback(client, XTYP_XACT_COMPLETE, fmt, h, topic, item, if ty & XTYP_MASK == XTYP_REQUEST & XTYP_MASK { r } else { 0 }, id, if r != 0 { DDE_FACK } else { 0 });
        return 1;
    }
    if res != 0 {
        wr(res, 0, if r != 0 { DDE_FACK } else { 0 });
    }
    r
}

/// DdePostAdvise(inst, topic, item): each advise link on them gets the
/// server's data (XTYP_ADVREQ) as XTYP_ADVDATA (none with XTYPF_NODATA).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdePostAdvise(id: u32, topic: u32, item: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    post_advise_remote(id, topic, item);
    let servers: Vec<(u32, u32)> = st().convs.iter().flatten().filter(|c| c.inst == id && !c.client && c.connected && c.remote.is_none() && (topic == 0 || c.topic == topic)).map(|c| (c.h, c.partner)).collect();
    for (sh, ch) in servers {
        let Some(cl) = conv(ch) else { continue };
        let (client, ctopic) = (cl.inst, cl.topic);
        let links: Vec<(u32, u32, u32)> = cl.links.iter().copied().filter(|l| item == 0 || l.0 == item).collect();
        let count = links.len() as u32;
        for (k, (it, fmt, fl)) in links.into_iter().enumerate() {
            let left = count - 1 - k as u32;
            let d = callback(id, XTYP_ADVREQ, fmt, sh, ctopic, it, 0, left, 0);
            if d == 0 || d == CBR_BLOCK {
                continue;
            }
            let payload = take_data(d);
            let cd = if fl & XTYPF_NODATA != 0 { 0 } else { payload.map_or(0, |(b, _, _)| new_data(b, it, fmt, false)) };
            callback(client, XTYP_ADVDATA, fmt, ch, ctopic, it, cd, 0, 0);
            if cd != 0 {
                free_data(cd);
            }
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeAbandonTransaction(id: u32, _h: u32, _x: u32) -> i32 {
    inst(id).is_some() as i32
}

/// DdeEnableCallback: nothing is ever held back (EC_QUERYWAITING 2:
/// none waiting).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeEnableCallback(id: u32, _h: u32, cmd: u32) -> i32 {
    if inst(id).is_none() {
        return 0;
    }
    (cmd != 2) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeImpersonateClient(h: u32) -> i32 {
    conv(h).is_some() as i32
}

/// DdeSetQualityOfService(hwnd, new, previous): kept as the default
/// (SECURITY_IMPERSONATION_LEVEL 2, dynamic tracking, effective only).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeSetQualityOfService(_h: u32, _new: u32, prev: u32) -> i32 {
    if prev != 0 {
        wr(prev, 0, 12);
        wr(prev, 4, 2);
        wr(prev, 8, 0x0101);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeGetQualityOfService(_c: u32, _s: u32, q: u32) -> i32 {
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
    crate::user32::CreateWindowExA(0, c.as_ptr() as u32, 0, crate::wnd::WS_POPUP, 0, 0, 0, 0, 0, 0, 0, 0) as u16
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
fn new_block(head: &[u8], data: &[u8]) -> u32 {
    let g = crate::kern::global_alloc(0x2002, (head.len() + data.len()).max(1) as u32);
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

fn block_bytes(g: u32) -> Vec<u8> {
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return Vec::new();
    }
    let v = unsafe { core::slice::from_raw_parts(p as *const u8, crate::kern::global_size(g) as usize) }.to_vec();
    crate::kern::global_unlock(g);
    v
}

/// A block's flags, format and data (DDEDATA, DDEPOKE, DDEADVISE).
fn block_parts(g: u32) -> (u16, u32, Vec<u8>) {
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
fn post(hc: u32, m: u32, lp: u32) -> bool {
    let Some(r) = conv(hc).and_then(|c| c.remote.as_ref()) else { return false };
    crate::user32::PostMessageA(r.partner, m, r.wnd as u32, lp) != 0
}

/// The conversation of window `w` with `partner` (a live one first).
fn conv_at(w: u16, partner: u32) -> Option<u32> {
    let mine = |c: &&Conv| c.remote.as_ref().is_some_and(|r| r.wnd == w && r.partner == partner);
    let all = st().convs.iter().flatten();
    all.clone().filter(mine).find(|c| c.connected).or_else(|| all.filter(mine).last()).map(|c| c.h)
}

/// The procedure of DDEML's windows (RS2DDEML).
pub fn wnd_proc(h: u16, m: u16, wp: u32, lp: u32) -> u32 {
    let m32 = m as u32;
    match m32 {
        WM_DDE_INITIATE => {
            if let Some(id) = inst_of_window(h) {
                server_initiate(id, h, wp, lp);
            }
            0
        }
        WM_DDE_ACK if st().connecting.as_ref().is_some_and(|c| c.1 == h) => {
            initiate_ack(h, wp, lp);
            0
        }
        WM_DDE_TERMINATE..=WM_DDE_EXECUTE => {
            match conv_at(h, wp) {
                Some(hc) if conv(hc).is_some_and(|c| c.client) => client_message(hc, m32, lp),
                Some(hc) => server_message(hc, m32, lp),
                None => stray(h, m32, wp, lp),
            }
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
fn stray(h: u16, m: u32, wp: u32, lp: u32) {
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
fn server_initiate(id: u32, _h: u16, client: u32, lp: u32) {
    // Our own instances' broadcasts (this process's servers were asked
    // directly).
    if client <= 0xffff && c_is_inst_window(client as u16) {
        return;
    }
    let Some(i) = inst(id) else { return };
    if i.flags & (APPCMD_CLIENTONLY | CBF_FAIL_CONNECTIONS) != 0 {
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
        let hc = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: id, partner: 0, service: s, topic: t, client: false, connected: true, user: 0, list: 0, links: Vec::new(), ctx: [0; CC], remote: Some(remote) }) as u32;
        if let Some(c) = conv(hc) {
            c.h = hc;
        }
        for x in [s, t] {
            if x != 0 {
                DdeKeepStringHandle(0, x);
            }
        }
        let ack = (atom_of(s) as u32) | (atom_of(t) as u32) << 16;
        crate::user32::SendMessageA(client, WM_DDE_ACK, w as u32, ack);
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

fn server_message(hc: u32, m: u32, lp: u32) {
    let Some(c) = conv(hc) else { return };
    let (id, topic, connected) = (c.inst, c.topic, c.connected);
    let flags = inst(id).map_or(0, |i| i.flags);
    if m == WM_DDE_TERMINATE {
        ended(hc);
        return;
    }
    if !connected {
        stray(c.remote.as_ref().map_or(0, |r| r.wnd), m, 0, lp);
        return;
    }
    match m {
        WM_DDE_REQUEST => {
            let (fmt, a) = (lp & 0xffff, (lp >> 16) as u16);
            let item = hsz_of_atom(a);
            let d = if flags & CBF_FAIL_REQUESTS == 0 { callback(id, XTYP_REQUEST, fmt, hc, topic, item, 0, 0, 0) } else { 0 };
            match (d != 0 && d != CBR_BLOCK).then(|| take_data(d)).flatten() {
                Some((b, _, f)) => {
                    let g = new_block(&head(dde::F_RELEASE | dde::F_RESPONSE, if f != 0 { f } else { fmt }), &b);
                    post(hc, WM_DDE_DATA, PackDDElParam(WM_DDE_DATA, g, a as u32));
                }
                None => {
                    post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, 0, a as u32));
                }
            }
            free_hsz(item);
        }
        WM_DDE_POKE => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            let (fl, fmt, b) = block_parts(g);
            let item = hsz_of_atom(a as u16);
            let st_ = if flags & CBF_FAIL_POKES == 0 {
                let d = new_data(b, item, fmt, false);
                let r = callback(id, XTYP_POKE, fmt, hc, topic, item, d, 0, 0);
                free_data(d);
                status_of(r)
            } else {
                0
            };
            if st_ & DDE_FACK != 0 && fl & dde::F_RELEASE != 0 {
                crate::kern::global_free(g);
            }
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, st_, a));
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
                status_of(r)
            } else {
                0
            };
            // The commands go back with the ACK (their owner frees them).
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, st_, lp));
        }
        WM_DDE_ADVISE => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            let (fl, fmt, _) = block_parts(g);
            let item = hsz_of_atom(a as u16);
            let ok = flags & CBF_FAIL_ADVISES == 0 && {
                let r = callback(id, XTYP_ADVSTART, fmt, hc, topic, item, 0, 0, 0);
                r != 0 && r != CBR_BLOCK
            };
            if ok {
                let xf = if fl & dde::F_DEFERUPD != 0 { XTYPF_NODATA } else { 0 } | if fl & dde::F_ACKREQ != 0 { XTYPF_ACKREQ } else { 0 };
                if let Some(c) = conv(hc) {
                    if let Some(i) = c.links.iter().position(|l| l.0 == item && l.1 == fmt) {
                        let old = c.links.remove(i);
                        free_hsz(old.0);
                    }
                    c.links.push((item, fmt, xf));
                }
                crate::kern::global_free(g);
            } else {
                free_hsz(item);
            }
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, if ok { DDE_FACK } else { 0 }, a));
        }
        WM_DDE_UNADVISE => {
            let (fmt, a) = (lp & 0xffff, (lp >> 16) as u16);
            let item = hsz_of_atom(a);
            let gone: Vec<(u32, u32, u32)> = conv(hc).map(|c| c.links.iter().copied().filter(|l| (item == 0 || l.0 == item) && (fmt == 0 || l.1 == fmt)).collect()).unwrap_or_default();
            if let Some(c) = conv(hc) {
                c.links.retain(|l| !gone.contains(l));
            }
            for (it, f, _) in gone {
                callback(id, XTYP_ADVSTOP, f, hc, topic, it, 0, 0, 0);
                free_hsz(it);
            }
            free_hsz(item);
            post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, DDE_FACK, a as u32));
        }
        WM_DDE_ACK => {
            // The client's acknowledgement of advise data.
            let (_, a) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            delete_atom(a as u16);
        }
        _ => {}
    }
}

/// DdePostAdvise's conversations with other processes: WM_DDE_DATA for
/// each of their links on the item.
fn post_advise_remote(id: u32, topic: u32, item: u32) {
    let convs: Vec<u32> = st().convs.iter().flatten().filter(|c| c.inst == id && !c.client && c.connected && c.remote.is_some() && (topic == 0 || c.topic == topic)).map(|c| c.h).collect();
    for hc in convs {
        let Some(c) = conv(hc) else { continue };
        let ctopic = c.topic;
        let links: Vec<(u32, u32, u32)> = c.links.iter().copied().filter(|l| item == 0 || l.0 == item).collect();
        let count = links.len() as u32;
        for (k, (it, fmt, fl)) in links.into_iter().enumerate() {
            let d = callback(id, XTYP_ADVREQ, fmt, hc, ctopic, it, 0, count - 1 - k as u32, 0);
            if d == 0 || d == CBR_BLOCK {
                continue;
            }
            let Some((b, _, _)) = take_data(d) else { continue };
            let ack = if fl & XTYPF_ACKREQ != 0 { dde::F_ACKREQ } else { 0 };
            let g = if fl & XTYPF_NODATA != 0 { 0 } else { new_block(&head(dde::F_RELEASE | ack, fmt), &b) };
            if !post(hc, WM_DDE_DATA, PackDDElParam(WM_DDE_DATA, g, atom_of(it) as u32)) && g != 0 {
                crate::kern::global_free(g);
            }
        }
    }
}

// ---- Client side ----

/// Broadcast WM_DDE_INITIATE for (service, topic) from the instance's
/// window: the conversations the answers made.
fn connect_remote(id: u32, svc: u32, topic: u32, all: bool, list: u32) -> Vec<u32> {
    let Some(w) = inst(id).map(|i| i.wnd).filter(|&w| w != 0) else { return Vec::new() };
    let saved = st().connecting.take();
    st().connecting = Some((id, w, list, all, Vec::new()));
    let (a, t) = (atom_of(svc), atom_of(topic));
    crate::user32::SendMessageA(0xffff, WM_DDE_INITIATE, w as u32, a as u32 | (t as u32) << 16);
    delete_atom(a);
    delete_atom(t);
    let found = st().connecting.take().map(|c| c.4).unwrap_or_default();
    st().connecting = saved;
    found
}

/// A server's WM_DDE_ACK to our WM_DDE_INITIATE: a conversation (one
/// server only for DdeConnect: the others are told it is over).
fn initiate_ack(h: u16, server: u32, lp: u32) {
    let (a, t) = (lp as u16, (lp >> 16) as u16);
    let (svc, topic) = (hsz_of_atom(a), hsz_of_atom(t));
    delete_atom(a);
    delete_atom(t);
    let Some((id, _, list, all, found)) = st().connecting.as_ref().map(|c| (c.0, c.1, c.2, c.3, c.4.len())) else { return };
    if !all && found > 0 {
        crate::user32::PostMessageA(server, WM_DDE_TERMINATE, h as u32, 0);
        free_hsz(svc);
        free_hsz(topic);
        return;
    }
    let remote = Remote { wnd: h, partner: server, xacts: Vec::new(), ended: false };
    let hc = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: id, partner: 0, service: svc, topic, client: true, connected: true, user: 0, list, links: Vec::new(), ctx: [0; CC], remote: Some(remote) }) as u32;
    if let Some(c) = conv(hc) {
        c.h = hc;
    }
    if let Some(c) = st().connecting.as_mut() {
        c.4.push(hc);
    }
}

/// A client transaction with a server in messages: posted, then waited
/// for (or left to complete with XTYP_XACT_COMPLETE).
fn client_transaction(hc: u32, item: u32, fmt: u32, ty: u32, bytes: Vec<u8>, timeout: u32, res: u32) -> u32 {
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
        XTYP_REQUEST => (WM_DDE_REQUEST, fmt & 0xffff | a << 16),
        XTYP_POKE => {
            mem = new_block(&head(dde::F_RELEASE, fmt), &bytes);
            (WM_DDE_POKE, PackDDElParam(WM_DDE_POKE, mem, a))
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
            (WM_DDE_ADVISE, PackDDElParam(WM_DDE_ADVISE, mem, a))
        }
        XTYP_ADVSTOP => (WM_DDE_UNADVISE, fmt & 0xffff | a << 16),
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
    let t = Xact { ty, item, fmt, id: x, asynchronous, mem, done: false, result: 0, status: 0, abandoned: false };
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
        } else if base == XTYP_ADVSTOP {
            c.links.retain(|l| !(l.0 == item && (fmt == 0 || l.1 == fmt)));
        }
    }
    let Some(r) = conv(hc).and_then(|c| c.remote.as_mut()) else { return };
    let t = &mut r.xacts[i];
    if t.abandoned || t.asynchronous {
        let t = r.xacts.remove(i);
        if t.asynchronous && !t.abandoned {
            let (id, topic) = conv(hc).map_or((0, 0), |c| (c.inst, c.topic));
            let data = if base == XTYP_REQUEST { result } else { 0 };
            callback(id, XTYP_XACT_COMPLETE, t.fmt, hc, topic, t.item, data, t.id, status);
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

fn client_message(hc: u32, m: u32, lp: u32) {
    let Some(c) = conv(hc) else { return };
    let (id, topic, connected) = (c.inst, c.topic, c.connected);
    if m == WM_DDE_TERMINATE {
        ended(hc);
        return;
    }
    if !connected {
        stray(c.remote.as_ref().map_or(0, |r| r.wnd), m, 0, lp);
        return;
    }
    match m {
        WM_DDE_DATA => {
            let (g, a) = crate::user2::unpack_dde(m, lp);
            FreeDDElParam(m, lp);
            let a = a as u16;
            let (fl, mut fmt, b) = if g != 0 { block_parts(g) } else { (0, 0, Vec::new()) };
            let item = hsz_of_atom(a);
            let link = conv(hc).and_then(|c| c.links.iter().copied().find(|l| l.0 == item && (g == 0 || l.1 == fmt)));
            let mut ack_req = fl & dde::F_ACKREQ != 0;
            let mut status = DDE_FACK;
            if fl & dde::F_RESPONSE != 0 && waiting(hc).is_some_and(|w| w.0 == XTYP_REQUEST) {
                finish(hc, new_data(b, item, fmt, false), DDE_FACK);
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
                status = status_of(r);
            }
            // Ours to free (fRelease) unless we refuse it: then the server's.
            if g != 0 && fl & dde::F_RELEASE != 0 && (!ack_req || status & DDE_FACK != 0) {
                crate::kern::global_free(g);
            }
            if ack_req {
                post(hc, WM_DDE_ACK, PackDDElParam(WM_DDE_ACK, status, a as u32));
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
                return;
            };
            match kind {
                // The commands, back.
                XTYP_EXECUTE => crate::kern::global_free(if hi != 0 { hi } else { mem }),
                _ => {
                    // A refused block stays ours.
                    if st_ & DDE_FACK == 0 && matches!(kind, XTYP_POKE | XTYP_ADVSTART) {
                        crate::kern::global_free(mem);
                    }
                    delete_atom(hi as u16);
                }
            }
            finish(hc, (st_ & DDE_FACK != 0) as u32, st_ & 0xffff);
        }
        // Not for a client: let go.
        _ => stray(0, m, 0, lp),
    }
}

// ---- The end of a conversation ----

/// DdeDisconnect of a conversation in messages: WM_DDE_TERMINATE; its
/// transactions fail.
fn terminate(hc: u32) {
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
