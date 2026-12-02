//! DDEML (DdeInitialize, DdeNameService, DdeConnect,
//! DdeClientTransaction, DdePostAdvise, string and data handles...)
//! between the DDEML instances of this process: a client's transaction
//! calls the server instance's callback directly and gives the result
//! back, as Windows' DDEML would after its WM_DDE_* exchange. Servers in
//! other processes are not reached (DdeConnect finds none there).
//!
//! String handles (HSZ) are this process's: one per name (case does not
//! matter), counted. Data handles (HDDEDATA) are blocks of this process;
//! one made with HDATA_APPOWNED stays until DdeFreeDataHandle, others
//! are freed once given to DDEML (a callback's result, a poke's or
//! execute's data). Asynchronous transactions (TIMEOUT_ASYNC) are done
//! at once and completed with XTYP_XACT_COMPLETE before they return.

use alloc::vec::Vec;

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
const DMLERR_DLL_NOT_INITIALIZED: u32 = 0x4003;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_NOTPROCESSED: u32 = 0x4009;
const DMLERR_NO_CONV_ESTABLISHED: u32 = 0x400a;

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
    /// A client's advise links: (item, format, flags).
    links: Vec<(u32, u32, u32)>,
    ctx: [u8; 28],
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
}

static S: crate::Global<State> = crate::Global::new(State { insts: Vec::new(), convs: Vec::new(), strs: Vec::new(), data: Vec::new(), lists: Vec::new(), next_inst: 1, next_xact: 1 });

fn st() -> &'static mut State {
    S.get()
}

const HSZ_BASE: u32 = 0xc000;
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
    let s = st();
    let id = s.next_inst;
    s.next_inst += 1;
    s.insts.push(Inst { id, callback: f, flags: cmd, wide, services: Vec::new(), filter: true, last_error: 0 });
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
        st().convs[(h - HCONV_BASE) as usize] = None;
    }
    let services = inst(id).map(|i| i.services.clone()).unwrap_or_default();
    for svc in services {
        announce(id, XTYP_UNREGISTER, svc);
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
    let mut ctx = [0u8; 28];
    if cc != 0 {
        unsafe { core::ptr::copy_nonoverlapping(cc as *const u8, ctx.as_mut_ptr(), 28) };
    }
    let c = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: client, partner: 0, service: svc, topic, client: true, connected: true, user: 0, list, links: Vec::new(), ctx }) as u32;
    let s = HCONV_BASE + slot(&mut st().convs, Conv { h: 0, inst: server, partner: c, service: svc, topic, client: false, connected: true, user: 0, list: 0, links: Vec::new(), ctx }) as u32;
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
            transact(h, item, fmt, XTYP_ADVSTART | (fl & (XTYPF_NODATA | XTYPF_ACKREQ)), Vec::new());
        }
    }
    h
}

/// DdeQueryConvInfo(hconv, transaction, CONVINFO): cb, hUser, the
/// partner, its service, the service asked for, the topic, the item,
/// format, type, status (ST_CONNECTED 1, ST_CLIENT 0x10, ST_ISSELF
/// 0x100), state (XST_CONNECTED 2), last error, the list, the
/// CONVCONTEXT, the windows (none). Its cb comes back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DdeQueryConvInfo(h: u32, _x: u32, p: u32) -> u32 {
    let Some(c) = conv(h) else { return 0 };
    if p == 0 {
        return 0;
    }
    let cb = rd(p, 0).min(88);
    let self_ = conv(c.partner).is_some_and(|q| q.inst == c.inst);
    let status = (c.connected as u32) | if c.client { 0x10 } else { 0 } | if self_ { 0x100 } else { 0 };
    let v = [cb, c.user, c.partner, c.service, c.service, c.topic, 0, 0, 0, status, if c.connected { 2 } else { 0 }, 0, c.list];
    let mut b = Vec::with_capacity(88);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.extend_from_slice(&c.ctx);
    b.extend_from_slice(&[0; 8]);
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
    let servers: Vec<(u32, u32)> = st().convs.iter().flatten().filter(|c| c.inst == id && !c.client && c.connected && (topic == 0 || c.topic == topic)).map(|c| (c.h, c.partner)).collect();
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
