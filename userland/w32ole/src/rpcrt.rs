//! RPCRT4's runtime: remote procedure calls between programs on this
//! machine (the protocol sequence "ncalrpc", and "ncacn_np" without a
//! network address), for stubs MIDL made with -Oicf (NdrClientCall2,
//! NdrServerCall2; ndr.rs writes the parameters). Visual C++'s compilers
//! share a program database through MSPDBSRV.EXE this way.
//!
//! An endpoint is the named pipe \PIPE\RPC\{endpoint}. A server makes it
//! with RpcServerUseProtseqEp (one process per endpoint: a mutex by the
//! same name) and takes connections once RpcServerListen is called, each
//! served by a thread of its own. A client's binding handle keeps the
//! connections it made that no call is using. Messages are frames: the
//! length, what it is (K_...), a number, the bytes. While a call waits
//! for its reply the server may call back (interfaces' [callback]
//! procedures), on the same connection.
//!
//! Context handles are numbers in the server's table of the client's
//! association (a binding handle), which lives as long as it has
//! connections; what is left in it then is run down. The client's side
//! of one is a block that names the binding and the number.

use alloc::{boxed::Box, rc::Rc, vec::Vec};

use crate::com::{CoTaskMemAlloc, CoTaskMemFree};
use crate::invoke::{call_float, call_stdcall};
use crate::ndr::{self, ptrat, putptr, u16at, u32at, u8at, Call, Contexts, RPC_X_BAD_STUB_DATA};
use crate::wire::{Rd, Res, W};
use crate::PTR;
use crate::{thunk, wstr, GetCurrentProcessId, GetCurrentThreadId, Global};

const RPC_S_OK: u32 = 0;
const ERROR_INVALID_HANDLE: u32 = 6;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_INVALID_ARG: u32 = 87;
const RPC_S_INVALID_STRING_BINDING: u32 = 1700;
const RPC_S_INVALID_BINDING: u32 = 1702;
const RPC_S_PROTSEQ_NOT_SUPPORTED: u32 = 1703;
const RPC_S_ALREADY_REGISTERED: u32 = 1711;
const RPC_S_ALREADY_LISTENING: u32 = 1713;
const RPC_S_NOT_LISTENING: u32 = 1715;
const RPC_S_UNKNOWN_IF: u32 = 1717;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const RPC_S_NO_CALL_ACTIVE: u32 = 1725;
const RPC_S_CALL_FAILED: u32 = 1726;
const RPC_S_DUPLICATE_ENDPOINT: u32 = 1740;
const RPC_S_PROCNUM_OUT_OF_RANGE: u32 = 1745;
const RPC_X_NULL_REF_POINTER: u32 = 1780;
const RPC_X_SS_IN_NULL_CONTEXT: u32 = 1775;
const ERROR_PIPE_BUSY: u32 = 231;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.RaiseException"]
    fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize);
    #[link_name = "W32KERN.CreateThread"]
    fn CreateThread(sa: usize, stack: usize, f: usize, arg: usize, flags: u32, tid: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
}

// ---- Frames ----

/// Client's: its process and association.
const K_HELLO: u32 = 1;
/// A call (the number: the procedure's), the interface in front.
const K_CALL: u32 = 2;
const K_REPLY: u32 = 3;
/// The number is the error.
const K_FAULT: u32 = 4;
/// The server's call of a [callback] procedure.
const K_CALLBACK: u32 = 5;

fn send(h: u32, kind: u32, number: u32, parts: &[&[u8]]) -> bool {
    let n: usize = parts.iter().map(|p| p.len()).sum();
    let mut b = Vec::with_capacity(n + 12);
    for v in [n as u32, kind, number] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    parts.iter().for_each(|p| b.extend_from_slice(p));
    b.chunks(0x8000).all(|c| {
        let mut at = 0;
        while at < c.len() {
            let mut done = 0;
            if unsafe { os2::DosWrite(h, c[at..].as_ptr(), (c.len() - at) as u32, &mut done) } != 0 {
                return false;
            }
            if done == 0 {
                unsafe { os2::DosSleep(1) };
            }
            at += done as usize;
        }
        true
    })
}

fn read_all(h: u32, b: &mut [u8]) -> bool {
    let mut at = 0;
    while at < b.len() {
        let mut done = 0;
        let n = (b.len() - at).min(0x8000) as u32;
        if unsafe { os2::DosRead(h, b[at..].as_mut_ptr(), n, &mut done) } != 0 || done == 0 {
            return false;
        }
        at += done as usize;
    }
    true
}

fn receive(h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut head = [0u8; 12];
    if !read_all(h, &mut head) {
        return None;
    }
    let v = |i: usize| u32::from_le_bytes(head[i * 4..i * 4 + 4].try_into().unwrap());
    if v(0) > 0x1000_0000 {
        return None;
    }
    let mut b = alloc::vec![0u8; v(0) as usize];
    read_all(h, &mut b).then_some((v(1), v(2), b))
}

// ---- Bindings ----

const BINDING: u32 = 0x4244_4e42;
const CONTEXT: u32 = 0x5458_4e43;
/// A server's handle for the call it serves.
const SERVING: u32 = 0x5652_4553;

fn call_handle() -> usize {
    static CALL: u32 = SERVING;
    &CALL as *const u32 as usize
}

struct Binding {
    pipe: Vec<u8>,
    /// The string binding.
    text: Vec<u16>,
    assoc: u32,
    /// Connections no call is using.
    idle: Vec<u32>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        for h in &self.idle {
            unsafe { os2::DosClose(*h) };
        }
    }
}

/// A binding handle, or a client's context handle (with its number).
#[repr(C)]
struct Handle {
    magic: u32,
    number: u32,
    b: Rc<Global<Binding>>,
}

/// (Rc's counts are touched under this.)
static COUNTS: Global<()> = Global::new(());

fn clone(b: &Rc<Global<Binding>>) -> Rc<Global<Binding>> {
    COUNTS.with(|_| b.clone())
}

fn new_handle(magic: u32, number: u32, b: Rc<Global<Binding>>) -> usize {
    Box::into_raw(Box::new(Handle { magic, number, b })) as usize
}

unsafe fn handle<'a>(h: usize, magic: u32) -> Option<&'a Handle> {
    (h != 0 && h % 4 == 0 && unsafe { u32at(h) } == magic).then(|| unsafe { &*(h as *const Handle) })
}

unsafe fn drop_handle(h: usize) {
    let mut b = unsafe { Box::from_raw(h as *mut Handle) };
    b.magic = 0;
    let last = COUNTS.with(|_| {
        let Handle { b, .. } = *b;
        Rc::into_inner(b)
    });
    drop(last);
}

fn pipe_name(endpoint: &[u16]) -> Vec<u8> {
    let mut p = b"\\PIPE\\RPC\\".to_vec();
    // (A pipe's name has no directories or spaces of its own.)
    p.extend(endpoint.iter().map(|&c| match c {
        0x21..=0x7e if !matches!(c as u8, b'\\' | b'/' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|' | b',') => c as u8,
        _ => b'_',
    }));
    p.push(0);
    p
}

fn local(protseq: &[u16]) -> bool {
    [&b"ncalrpc"[..], b"ncacn_np"].iter().any(|p| p.len() == protseq.len() && p.iter().zip(protseq).all(|(a, b)| *a as u16 == *b | 0x20 * (*b < 0x5b && *b > 0x40) as u16))
}

/// Connect to an endpoint.
fn connect(pipe: &[u8], assoc: u32) -> Res<u32> {
    for _ in 0..200 {
        let (mut h, mut act) = (0, 0);
        // OPEN_ACTION_OPEN_IF_EXISTS; NOINHERIT, DENYNONE, READWRITE.
        let rc = unsafe { os2::DosOpen(pipe.as_ptr(), &mut h, &mut act, 0, 0, 1, 0xc2, core::ptr::null_mut()) };
        match rc {
            0 => {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&unsafe { GetCurrentProcessId() }.to_le_bytes());
                b[4..].copy_from_slice(&assoc.to_le_bytes());
                if send(h, K_HELLO, 0, &[&b]) {
                    return Ok(h);
                }
                unsafe { os2::DosClose(h) };
            }
            ERROR_PIPE_BUSY => {
                unsafe { os2::DosWaitNPipe(pipe.as_ptr(), 50) };
            }
            _ => return Err(RPC_S_SERVER_UNAVAILABLE),
        }
    }
    Err(RPC_S_SERVER_UNAVAILABLE)
}

/// Write down a compound string binding.
fn compose(uuid: &[u16], protseq: &[u16], addr: &[u16], endpoint: &[u16], options: &[u16]) -> Vec<u16> {
    let mut s = uuid.to_vec();
    if !s.is_empty() {
        s.push(b'@' as u16);
    }
    s.extend_from_slice(protseq);
    s.push(b':' as u16);
    s.extend_from_slice(addr);
    if !endpoint.is_empty() || !options.is_empty() {
        s.push(b'[' as u16);
        for &c in endpoint {
            if matches!(c as u8, b'\\') {
                s.push(c);
            }
            s.push(c);
        }
        if !options.is_empty() {
            s.push(b',' as u16);
            s.extend_from_slice(options);
        }
        s.push(b']' as u16);
    }
    s
}

/// (protocol sequence, endpoint) of a string binding.
fn parse(s: &[u16]) -> Option<(Vec<u16>, Vec<u16>)> {
    let s = s.iter().position(|&c| c == b'@' as u16).map_or(s, |i| &s[i + 1..]);
    let colon = s.iter().position(|&c| c == b':' as u16)?;
    let mut ep = Vec::new();
    if let Some(i) = s.iter().position(|&c| c == b'[' as u16) {
        let mut it = s[i + 1..].iter();
        while let Some(&c) = it.next() {
            match c as u8 {
                b']' | b',' => break,
                b'\\' => ep.extend(it.next()),
                _ => ep.push(c),
            }
        }
        let key: Vec<u16> = "endpoint=".encode_utf16().collect();
        if ep.starts_with(&key) {
            ep.drain(..key.len());
        }
    }
    Some((s[..colon].to_vec(), ep))
}

unsafe fn give_w(s: &[u16], out: *mut *mut u16) -> u32 {
    let p = CoTaskMemAlloc(2 * (s.len() + 1)) as *mut u16;
    if p.is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        *p.add(s.len()) = 0;
        *out = p;
    }
    RPC_S_OK
}

unsafe fn give_a(s: &[u16], out: *mut *mut u8) -> u32 {
    let p = CoTaskMemAlloc(s.len() + 1);
    if p.is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    unsafe {
        s.iter().enumerate().for_each(|(i, &c)| *p.add(i) = c as u8);
        *p.add(s.len()) = 0;
        *out = p;
    }
    RPC_S_OK
}

unsafe fn wide(s: *const u8) -> Vec<u16> {
    if s.is_null() {
        return Vec::new();
    }
    unsafe { core::ffi::CStr::from_ptr(s as *const _) }.to_bytes().iter().map(|&b| b as u16).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcStringBindingComposeW(uuid: *const u16, protseq: *const u16, addr: *const u16, endpoint: *const u16, options: *const u16, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return RPC_S_OK;
    }
    unsafe { give_w(&compose(wstr(uuid), wstr(protseq), wstr(addr), wstr(endpoint), wstr(options)), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcStringBindingComposeA(uuid: *const u8, protseq: *const u8, addr: *const u8, endpoint: *const u8, options: *const u8, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return RPC_S_OK;
    }
    unsafe { give_a(&compose(&wide(uuid), &wide(protseq), &wide(addr), &wide(endpoint), &wide(options)), out) }
}

fn from_string(s: &[u16], out: *mut usize) -> u32 {
    let Some((protseq, endpoint)) = parse(s) else { return RPC_S_INVALID_STRING_BINDING };
    if !local(&protseq) {
        return RPC_S_PROTSEQ_NOT_SUPPORTED;
    }
    static NEXT: Global<u32> = Global::new(0);
    let assoc = NEXT.with(|n| {
        *n += 1;
        *n
    });
    let b = Binding { pipe: pipe_name(&endpoint), text: s.to_vec(), assoc, idle: Vec::new() };
    unsafe { *out = new_handle(BINDING, 0, Rc::new(Global::new(b))) };
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingFromStringBindingW(s: *const u16, out: *mut usize) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    from_string(unsafe { wstr(s) }, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingFromStringBindingA(s: *const u8, out: *mut usize) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    from_string(&unsafe { wide(s) }, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingToStringBindingW(h: usize, out: *mut *mut u16) -> u32 {
    match unsafe { handle(h, BINDING) } {
        Some(x) => unsafe { give_w(&x.b.with(|b| b.text.clone()), out) },
        None => RPC_S_INVALID_BINDING,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingFree(h: *mut usize) -> u32 {
    if h.is_null() || unsafe { handle(*h, BINDING) }.is_none() {
        return RPC_S_INVALID_BINDING;
    }
    unsafe {
        drop_handle(*h);
        *h = 0;
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingCopy(h: usize, out: *mut usize) -> u32 {
    match unsafe { handle(h, BINDING) } {
        Some(x) => from_string(&x.b.with(|b| b.text.clone()), out),
        None => RPC_S_INVALID_BINDING,
    }
}

/// (There is nobody else to authenticate to on this machine.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcBindingSetAuthInfoExW(_h: usize, _name: usize, _level: u32, _svc: u32, _id: usize, _authz: u32, _qos: usize) -> u32 {
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcBindingSetAuthInfoW(_h: usize, _name: usize, _level: u32, _svc: u32, _id: usize, _authz: u32) -> u32 {
    RPC_S_OK
}

/// The client's side of a context handle its server is gone from.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcSsDestroyClientContext(h: *mut usize) {
    unsafe {
        if !h.is_null() && handle(*h, CONTEXT).is_some() {
            drop_handle(*h);
            *h = 0;
        }
    }
}

// ---- Calls ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcRaiseException(code: u32) {
    unsafe { RaiseException(code, 0, 0, core::ptr::null()) };
}

/// Whether an exception handler around an RPC call should take it: not
/// the ones that are the program's own faults.
#[unsafe(no_mangle)]
pub extern "stdcall" fn I_RpcExceptionFilter(code: u32) -> i32 {
    !matches!(code, 0xc000_0005 | 0x8000_0001 | 0xc000_00fd | 0xc000_001d | 0xc000_0096 | 0xc000_00aa | 0x8000_0002 | 0x8000_0003) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcExceptionFilter(code: u32) -> i32 {
    I_RpcExceptionFilter(code)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn I_RpcMapWin32Status(status: u32) -> u32 {
    status
}

/// The calls being served, by thread: (thread, connection, interface,
/// association), the innermost last.
static SERVED: Global<Vec<(u32, u32, usize, u32)>> = Global::new(Vec::new());

fn serving() -> Option<(u32, usize, u32)> {
    let t = unsafe { GetCurrentThreadId() };
    SERVED.with(|s| s.iter().rev().find(|e| e.0 == t).map(|e| (e.1, e.2, e.3)))
}

/// Send a call on a connection and wait for its reply, serving callbacks
/// of interface `spec` meanwhile.
fn transact(h: u32, kind: u32, number: u32, spec: usize, body: &[u8]) -> Res<Vec<u8>> {
    // (GUID and version, behind the structure's length.)
    let id = unsafe { core::slice::from_raw_parts((spec + 4) as *const u8, 20) };
    if !send(h, kind, number, &[id, body]) {
        return Err(RPC_S_SERVER_UNAVAILABLE);
    }
    loop {
        match receive(h) {
            Some((K_REPLY, _, b)) => return Ok(b),
            Some((K_FAULT, e, _)) => return Err(e),
            Some((K_CALLBACK, n, b)) if kind == K_CALL => {
                let r = dispatch(spec, 0, n, &b[20.min(b.len())..], h, 0);
                if !answer(h, r) {
                    return Err(RPC_S_CALL_FAILED);
                }
            }
            _ => return Err(RPC_S_CALL_FAILED),
        }
    }
}

fn answer(h: u32, r: Res<Vec<u8>>) -> bool {
    match r {
        Ok(b) => send(h, K_REPLY, 0, &[&b]),
        Err(e) => send(h, K_FAULT, e, &[]),
    }
}

/// A call on a binding: on an idle connection of it, or a new one.
fn call(b: &Global<Binding>, number: u32, spec: usize, body: &[u8]) -> Res<Vec<u8>> {
    let (mut h, pipe, assoc) = b.with(|b| (b.idle.pop(), b.pipe.clone(), b.assoc));
    loop {
        let (c, old) = match h.take() {
            Some(c) => (c, true),
            None => (connect(&pipe, assoc)?, false),
        };
        let r = transact(c, K_CALL, number, spec, body);
        if matches!(r, Err(RPC_S_SERVER_UNAVAILABLE | RPC_S_CALL_FAILED)) {
            unsafe { os2::DosClose(c) };
            if old && r == Err(RPC_S_SERVER_UNAVAILABLE) {
                continue;
            }
        } else {
            b.with(|b| b.idle.push(c));
        }
        return r;
    }
}

/// A procedure's description, at `p` in its format string.
pub struct Proc {
    handle: u8,
    flags: u8,
    number: u32,
    /// The bytes of the arguments.
    pub stack: usize,
    /// The explicit binding handle's description.
    binding: usize,
    pub robust: bool,
    params: usize,
    pub count: u32,
}

pub const PF_IN: u32 = 8;
pub const PF_OUT: u32 = 0x10;
pub const PF_RETURN: u32 = 0x20;
const PF_BASE: u32 = 0x40;
const PF_VALUE: u32 = 0x80;
const PF_SIMPLE_REF: u32 = 0x100;

pub unsafe fn proc_at(p: usize) -> Proc {
    unsafe {
        let (handle, flags) = (u8at(p), u8at(p + 1));
        let mut q = p + if flags & 8 != 0 { 6 } else { 2 };
        let (number, stack) = (u16at(q), u16at(q + 2));
        q += 4;
        let binding = q;
        if handle == 0 {
            q += if u8at(q) == 0x32 { 4 } else { 6 };
        }
        // The client's and server's buffer sizes, Oi2 flags, count.
        let (oi2, count) = (u8at(q + 4), u8at(q + 5) as u32);
        q += 6;
        let mut robust = false;
        if oi2 & 0x40 != 0 {
            robust = u8at(q + 1) & 1 != 0;
            q += u8at(q) as usize;
        }
        Proc { handle, flags, number: number as u32, stack, binding, robust, params: q, count }
    }
}

/// Is the compound type `t`, passed by value, where the stack says? In
/// Win64 it is if it does not fit a register.
unsafe fn value_by_address(t: usize) -> bool {
    unsafe {
        crate::invoke::by_address(match u8at(t) {
            0x15 | 0x16 | 0x1a => u16at(t + 2),
            // An encapsulated union's arms, behind its tag.
            0x2a => u16at(t + 2) + (u8at(t + 1) >> 4) as usize,
            0xb4 => u16at(t + 4),
            _ => PTR,
        })
    }
}

/// A parameter: (flags, type, place on the stack, whether what the stack
/// has there is its address).
pub unsafe fn param(p: &Proc, i: u32, types: usize, stack: usize) -> (u32, usize, usize, bool) {
    unsafe {
        let d = p.params + 6 * i as usize;
        let (flags, at) = (u16at(d) as u32, stack + u16at(d + 2));
        if flags & PF_BASE != 0 {
            return (flags, d + 4, at, flags & PF_SIMPLE_REF != 0);
        }
        let t = types + u16at(d + 4);
        if flags & PF_SIMPLE_REF != 0 {
            return (flags, t, at, true);
        }
        match u8at(t) {
            0x11 => (flags, if u8at(t + 1) & 8 != 0 { t + 2 } else { (t + 2).wrapping_add(ndr::i16at(t + 2) as usize) }, at, true),
            0x12..=0x14 | 0x2f | 0x30 => (flags, t, at, false),
            _ => (flags, t, at, flags & PF_VALUE == 0 || value_by_address(t)),
        }
    }
}

/// The client's context handles.
struct ClientContexts {
    b: Option<Rc<Global<Binding>>>,
}

impl Contexts for ClientContexts {
    unsafe fn put(&mut self, at: usize, desc: usize, w: &mut W) -> Res<()> {
        unsafe {
            let h = ptrat(at);
            match handle(h, CONTEXT) {
                Some(c) => w.u32(c.number),
                None if h == 0 && u8at(desc + 1) & 1 == 0 => w.u32(0),
                None if h == 0 => return Err(RPC_X_SS_IN_NULL_CONTEXT),
                None => return Err(ERROR_INVALID_HANDLE),
            }
            Ok(())
        }
    }

    unsafe fn get(&mut self, at: usize, _desc: usize, r: &mut Rd) -> Res<()> {
        unsafe {
            let n = r.u32()?;
            let old = ptrat(at);
            let known = handle(old, CONTEXT).map(|c| c.number);
            if known == Some(n) {
                return Ok(());
            }
            if known.is_some() {
                drop_handle(old);
            }
            let b = self.b.as_ref().ok_or(RPC_S_INVALID_BINDING)?;
            putptr(at, if n == 0 { 0 } else { new_handle(CONTEXT, n, clone(b)) });
            Ok(())
        }
    }
}

/// The server's context handles of a client's association.
struct Association {
    client: (u32, u32),
    id: u32,
    connections: u32,
    /// (number, the program's value, its rundown routine)
    contexts: Vec<(u32, usize, usize)>,
}

static ASSOCIATIONS: Global<Vec<Association>> = Global::new(Vec::new());

struct ServerContexts {
    assoc: u32,
    stub: usize,
    /// The numbers of those read into variables.
    read: Vec<(usize, u32)>,
}

impl ServerContexts {
    fn with<R>(&self, f: impl FnOnce(&mut Association) -> R) -> Res<R> {
        ASSOCIATIONS.with(|a| a.iter_mut().find(|a| a.id == self.assoc).map(f)).ok_or(ERROR_INVALID_HANDLE)
    }
}

impl Contexts for ServerContexts {
    unsafe fn put(&mut self, at: usize, desc: usize, w: &mut W) -> Res<()> {
        static NEXT: Global<u32> = Global::new(0);
        let value = unsafe { ptrat(at) };
        let mut number = self.read.iter().find(|e| e.0 == at).map_or(0, |e| e.1);
        if value == 0 {
            self.with(|a| a.contexts.retain(|c| c.0 != number))?;
            number = 0;
        } else if number != 0 {
            self.with(|a| a.contexts.iter_mut().filter(|c| c.0 == number).for_each(|c| c.1 = value))?;
        } else {
            number = NEXT.with(|n| {
                *n += 1;
                *n
            });
            let table = unsafe { ptrat(self.stub + 4 * PTR) };
            let rundown = if table == 0 { 0 } else { unsafe { ptrat(table + PTR * u8at(desc + 2) as usize) } };
            self.with(|a| a.contexts.push((number, value, rundown)))?;
        }
        w.u32(number);
        Ok(())
    }

    unsafe fn get(&mut self, at: usize, _desc: usize, r: &mut Rd) -> Res<()> {
        let n = r.u32()?;
        let v = match n {
            0 => 0,
            _ => self.with(|a| a.contexts.iter().find(|c| c.0 == n).map(|c| c.1))?.ok_or(ERROR_INVALID_HANDLE)?,
        };
        unsafe { putptr(at, v) };
        self.read.push((at, n));
        Ok(())
    }
}

/// The binding a call's client is to use: a callback goes to the client
/// being served (None).
unsafe fn binding_of(stub: usize, p: &Proc, stack: usize) -> Res<Option<Rc<Global<Binding>>>> {
    unsafe {
        let h = match p.handle {
            0x34 => return Ok(None),
            // Implicit: the variable the stub names.
            0x31..=0x33 => ptrat(ptrat(stub + 3 * PTR)),
            0 => {
                let d = p.binding;
                let mut h = ptrat(stack + u16at(d + 2));
                if u8at(d + 1) & 0x80 != 0 && h != 0 {
                    h = ptrat(h);
                }
                if u8at(d) == 0x30 {
                    return match handle(h, CONTEXT) {
                        Some(c) => Ok(Some(clone(&c.b))),
                        None if h == 0 => Err(RPC_X_SS_IN_NULL_CONTEXT),
                        None => Err(ERROR_INVALID_HANDLE),
                    };
                }
                if u8at(d) == 0x31 {
                    // A generic handle: the program's bind routine.
                    let pair = ptrat(stub + 5 * PTR) + 2 * PTR * u16at(d + 4);
                    h = call_stdcall(ptrat(pair), &[h]).0;
                }
                h
            }
            _ => return Err(RPC_S_INVALID_BINDING),
        };
        handle(h, BINDING).map(|x| Some(clone(&x.b))).ok_or(RPC_S_INVALID_BINDING)
    }
}

/// Make a call: its result (EAX, EDX).
unsafe fn client_call(stub: usize, p: &Proc, stack: usize) -> Res<u64> {
    unsafe {
        let spec = ptrat(stub);
        let types = ptrat(stub + 8 * PTR);
        let b = binding_of(stub, p, stack)?;
        let mut contexts = ClientContexts { b: b.as_ref().map(clone) };
        let mut w = W::default();
        let mut c = Call { stub, stack, robust: p.robust, server: false, arena: Vec::new(), fresh: false, ctx: &mut contexts, visit: None };
        let place = |at: usize, by_ref: bool| match by_ref {
            true if ptrat(at) == 0 => Err(RPC_X_NULL_REF_POINTER),
            true => Ok(ptrat(at)),
            false => Ok(at),
        };
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(p, i, types, stack);
            if flags & PF_RETURN != 0 {
                continue;
            }
            let at = place(at, by_ref)?;
            if flags & PF_IN != 0 {
                if by_ref {
                    w.u32(c.size_of(t, at)? as u32);
                }
                c.put(t, at, at, &mut w)?;
            }
        }
        let reply = match &b {
            Some(b) => call(b, p.number, spec, &w.0)?,
            None => {
                let (h, _, _) = serving().ok_or(RPC_S_NO_CALL_ACTIVE)?;
                transact(h, K_CALLBACK, p.number, spec, &w.0)?
            }
        };
        let mut r = Rd::new(&reply);
        let mut result = [0u32; 2];
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(p, i, types, stack);
            if flags & PF_OUT == 0 {
                continue;
            }
            c.fresh = flags & PF_IN == 0;
            if flags & PF_RETURN != 0 {
                let at = result.as_mut_ptr() as usize;
                c.get(t, at, at, &mut r).map_err(bad_data)?;
            } else {
                let at = place(at, by_ref)?;
                if c.fresh && u8at(t) == 0x30 {
                    putptr(at, 0);
                }
                c.get(t, at, at, &mut r).map_err(bad_data)?;
            }
        }
        let result = core::hint::black_box(result);
        Ok(result[0] as u64 | (result[1] as u64) << 32)
    }
}

fn bad_data(e: u32) -> u32 {
    if e == crate::wire::RPC_E_INVALID_DATA { RPC_X_BAD_STUB_DATA } else { e }
}

/// (In Win64 the arguments follow the format string, themselves: `args` is
/// where they are, exports64.extra.)
#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
#[cfg_attr(target_arch = "x86_64", unsafe(export_name = "rs2_NdrClientCall2"))]
pub unsafe extern "C" fn NdrClientCall2(stub: usize, format: usize, args: usize) -> u64 {
    unsafe {
        let p = proc_at(format);
        let e = match client_call(stub, &p, args) {
            Ok(r) => return r,
            Err(e) => bad_data(e),
        };
        if crate::tracing() {
            crate::trace(format_args!("rpc: call {} failed: {e}", p.number));
        }
        // [comm_status] and [fault_status] parameters take the error.
        let table = ptrat(stub + crate::at(0x34, 96));
        if p.flags & 0x20 != 0 && table != 0 {
            let d = table + 4 * p.number as usize + if matches!(e, RPC_S_SERVER_UNAVAILABLE | RPC_S_CALL_FAILED) { 0 } else { 2 };
            match ndr::i16at(d) {
                -1 => return e as u64,
                o if o >= 0 => {
                    (ptrat(args + o as usize) as *mut u32).write_unaligned(e);
                    return 0;
                }
                _ => {}
            }
        }
        RaiseException(e, 0, 0, core::ptr::null());
        0
    }
}

// ---- The server ----

/// RPC_MESSAGE.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Message {
    handle: usize,
    data_rep: u32,
    buffer: usize,
    len: u32,
    number: u32,
    syntax: usize,
    spec: usize,
    reserved: usize,
    epv: usize,
    context: usize,
    flags: u32,
}

/// An interface's procedure called with the bytes of its parameters, by
/// way of its dispatch table (NdrServerCall2): the reply's bytes.
fn dispatch(spec: usize, epv: usize, number: u32, data: &[u8], h: u32, assoc: u32) -> Res<Vec<u8>> {
    unsafe {
        let table = ptrat(spec + crate::at(0x2c, 48));
        if table == 0 || number >= u32at(table) {
            return Err(RPC_S_PROCNUM_OUT_OF_RANGE);
        }
        let f = ptrat(ptrat(table + PTR) + PTR * number as usize);
        let mut m = Message { handle: call_handle(), data_rep: 0x10, buffer: data.as_ptr() as usize, len: data.len() as u32, number, spec, epv, ..Default::default() };
        let t = GetCurrentThreadId();
        SERVED.with(|s| s.push((t, h, spec, assoc)));
        call_stdcall(f, &[&mut m as *mut Message as usize]);
        SERVED.with(|s| {
            if let Some(i) = s.iter().rposition(|e| e.0 == t) {
                s.remove(i);
            }
        });
        let m = core::hint::black_box(m);
        if m.reserved != SERVING as usize {
            // A stub of another kind served it.
            return Err(RPC_S_CALL_FAILED);
        }
        let reply = *Box::from_raw(m.buffer as *mut Vec<u8>);
        if m.flags != 0 { Err(m.flags) } else { Ok(reply) }
    }
}

/// The dispatch tables' entry: calls the interface's routine with the
/// parameters in the message, and leaves the reply there.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NdrServerCall2(m: *mut Message) {
    unsafe {
        let g = &mut *m;
        let data = core::slice::from_raw_parts(g.buffer as *const u8, g.len as usize);
        let (reply, e) = match server_call(g.spec, g.epv, g.number, data) {
            Ok(b) => (b, 0),
            Err(e) => (Vec::new(), bad_data(e)),
        };
        if e != 0 && crate::tracing() {
            crate::trace(format_args!("rpc: serving {} failed: {e}", g.number));
        }
        g.buffer = Box::into_raw(Box::new(reply)) as usize;
        g.reserved = SERVING as usize;
        g.flags = e;
    }
}

unsafe fn server_call(spec: usize, epv: usize, number: u32, data: &[u8]) -> Res<Vec<u8>> {
    unsafe {
        // MIDL_SERVER_INFO
        let info = ptrat(spec + crate::at(0x3c, 80));
        if info == 0 {
            return Err(RPC_S_UNKNOWN_IF);
        }
        let stub = ptrat(info);
        let p = proc_at(ptrat(info + 2 * PTR) + u16at(ptrat(info + 3 * PTR) + 2 * number as usize));
        let types = ptrat(stub + 8 * PTR);
        let mut args = alloc::vec![0usize; p.stack / PTR + 2];
        let stack = args.as_mut_ptr() as usize;
        let mut contexts = ServerContexts { assoc: serving().map_or(0, |s| s.2), stub, read: Vec::new() };
        let mut c = Call { stub, stack, robust: p.robust, server: true, arena: Vec::new(), fresh: false, ctx: &mut contexts, visit: None };
        if p.handle == 0 && u8at(p.binding) == 0x32 {
            putptr(stack + u16at(p.binding + 2), call_handle());
        }
        let mut r = Rd::new(data);
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(&p, i, types, stack);
            if flags & (PF_IN | PF_RETURN) != PF_IN {
                continue;
            }
            let mut to = at;
            if by_ref {
                let n = r.u32()? as usize;
                to = c.block(n)?;
                putptr(at, to);
            }
            c.get(t, to, to, &mut r)?;
        }
        let mut ret = 0;
        let mut words = p.stack / PTR;
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(&p, i, types, stack);
            if flags & PF_RETURN != 0 {
                ret = t;
                words = (at - stack) / PTR;
            } else if flags & (PF_IN | PF_OUT) == PF_OUT && by_ref {
                let to = c.out(t)?;
                putptr(at, to);
            }
        }
        let routines = if epv != 0 { epv } else { ptrat(info + PTR) };
        let f = ptrat(routines + PTR * number as usize);
        if crate::tracing() {
            crate::trace(format_args!("rpc: {number} ({f:#x}) {:x?}", &args[..words]));
        }
        let given = core::slice::from_raw_parts(stack as *const usize, words).to_vec();
        let mut result = [0u32; 2];
        match if ret != 0 { u8at(ret) } else { 0 } {
            0x0a => result[0] = call_float(f, &given, false) as u32,
            0x0c => {
                let v = call_float(f, &given, true);
                result = [v as u32, (v >> 32) as u32];
            }
            _ => {
                let (a, d) = call_stdcall(f, &given);
                result = [a as u32, d];
            }
        }
        let mut w = W::default();
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(&p, i, types, stack);
            if flags & PF_OUT == 0 {
                continue;
            }
            let at = if flags & PF_RETURN != 0 {
                result.as_mut_ptr() as usize
            } else if by_ref {
                ptrat(at)
            } else {
                at
            };
            c.put(t, at, at, &mut w)?;
        }
        Ok(w.0)
    }
}

struct Interface {
    spec: usize,
    epv: usize,
    callback: usize,
}

struct Server {
    /// Endpoints: the pipe's name, its first instance until listening.
    endpoints: Vec<(Vec<u8>, u32)>,
    interfaces: Vec<Interface>,
    listening: bool,
    /// Posted by RpcMgmtStopServerListening.
    stop: u32,
    /// Calls received.
    calls: u32,
}

static SERVER: Global<Server> = Global::new(Server { endpoints: Vec::new(), interfaces: Vec::new(), listening: false, stop: 0, calls: 0 });

/// An instance of an endpoint's pipe.
fn instance(pipe: &[u8]) -> u32 {
    let mut h = 0;
    // Duplex, not inherited; bytes, waiting, any number of instances.
    let rc = unsafe { os2::DosCreateNPipe(pipe.as_ptr(), &mut h, 0x82, 0xff, 0x8000, 0x8000, 1000) };
    if rc == 0 { h } else { 0 }
}

fn use_endpoint(protseq: &[u16], endpoint: &[u16]) -> u32 {
    if !local(protseq) {
        return RPC_S_PROTSEQ_NOT_SUPPORTED;
    }
    let pipe = pipe_name(endpoint);
    let mut name = b"\\SEM32".to_vec();
    name.extend_from_slice(&pipe[5..]);
    let mut sem = 0;
    if unsafe { os2::DosCreateMutexSem(name.as_ptr(), &mut sem, 0, 0) } != 0 {
        return RPC_S_DUPLICATE_ENDPOINT;
    }
    let h = instance(&pipe);
    if h == 0 {
        return RPC_S_DUPLICATE_ENDPOINT;
    }
    SERVER.with(|s| s.endpoints.push((pipe.clone(), h)));
    if SERVER.with(|s| s.listening) {
        listen_at(pipe, h);
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcServerUseProtseqEpW(protseq: *const u16, _max: u32, endpoint: *const u16, _sd: usize) -> u32 {
    use_endpoint(unsafe { wstr(protseq) }, unsafe { wstr(endpoint) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcServerUseProtseqEpA(protseq: *const u8, _max: u32, endpoint: *const u8, _sd: usize) -> u32 {
    use_endpoint(&unsafe { wide(protseq) }, &unsafe { wide(endpoint) })
}

fn register(spec: usize, epv: usize, callback: usize) -> u32 {
    if spec == 0 {
        return RPC_S_INVALID_ARG;
    }
    SERVER.with(|s| {
        if s.interfaces.iter().any(|i| i.spec == spec) {
            return RPC_S_ALREADY_REGISTERED;
        }
        s.interfaces.push(Interface { spec, epv, callback });
        RPC_S_OK
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerRegisterIf(spec: usize, _ty: usize, epv: usize) -> u32 {
    register(spec, epv, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerRegisterIfEx(spec: usize, _ty: usize, epv: usize, flags: u32, _max: u32, callback: usize) -> u32 {
    auto_listen(flags, register(spec, epv, callback))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerRegisterIf2(spec: usize, _ty: usize, epv: usize, flags: u32, _max: u32, _size: u32, callback: usize) -> u32 {
    auto_listen(flags, register(spec, epv, callback))
}

/// RPC_IF_AUTOLISTEN: calls are taken without RpcServerListen.
fn auto_listen(flags: u32, rc: u32) -> u32 {
    if rc == RPC_S_OK && flags & 1 != 0 {
        RpcServerListen(1, 1, 1);
    }
    rc
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerUnregisterIf(spec: usize, _ty: usize, _wait: u32) -> u32 {
    SERVER.with(|s| {
        let n = s.interfaces.len();
        s.interfaces.retain(|i| spec != 0 && i.spec != spec);
        if spec != 0 && s.interfaces.len() == n { RPC_S_UNKNOWN_IF } else { RPC_S_OK }
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerUnregisterIfEx(spec: usize, ty: usize, _rundown: i32) -> u32 {
    RpcServerUnregisterIf(spec, ty, 0)
}

/// Run `f` (a thunk) on a thread of its own with `arg`.
fn thread(f: unsafe extern "C" fn(), arg: usize) -> bool {
    let mut tid = 0;
    let h = unsafe { CreateThread(0, 0, f as usize, arg, 0, &mut tid) };
    if h != 0 {
        unsafe { CloseHandle(h) };
    }
    h != 0
}

fn listen_at(pipe: Vec<u8>, h: u32) {
    let arg = Box::into_raw(Box::new((pipe, h))) as usize;
    thread(__rpc_accept, arg);
}

/// Takes an endpoint's connections.
unsafe extern "stdcall" fn accept(arg: usize) -> u32 {
    let (pipe, mut h) = *unsafe { Box::from_raw(arg as *mut (Vec<u8>, u32)) };
    while h != 0 {
        let rc = unsafe { os2::DosConnectNPipe(h) };
        if !SERVER.with(|s| s.listening) {
            unsafe { os2::DosClose(h) };
            break;
        }
        let next = instance(&pipe);
        if rc != 0 || !thread(__rpc_serve, h as usize) {
            unsafe { os2::DosClose(h) };
        }
        h = next;
    }
    0
}

thunk!(__rpc_accept, accept, 1);

/// Serves a connection until the client closes it.
unsafe extern "stdcall" fn serve(h: usize) -> u32 {
    let h = h as u32;
    if let Some((K_HELLO, _, b)) = receive(h) {
        let mut r = Rd::new(&b);
        let client = (r.u32().unwrap_or(0), r.u32().unwrap_or(0));
        static NEXT: Global<u32> = Global::new(0);
        let new = NEXT.with(|n| {
            *n += 1;
            *n
        });
        let assoc = ASSOCIATIONS.with(|a| match a.iter_mut().find(|a| a.client == client) {
            Some(a) => {
                a.connections += 1;
                a.id
            }
            None => {
                a.push(Association { client, id: new, connections: 1, contexts: Vec::new() });
                new
            }
        });
        let mut allowed = Vec::new();
        while let Some((K_CALL, number, b)) = receive(h) {
            let r = serve_call(h, assoc, number, &b, &mut allowed);
            if !answer(h, r) {
                break;
            }
        }
        // The client's last connection: its contexts are run down.
        let left = ASSOCIATIONS.with(|a| {
            let i = a.iter().position(|a| a.id == assoc)?;
            a[i].connections -= 1;
            (a[i].connections == 0).then(|| a.remove(i).contexts)
        });
        for (_, value, rundown) in left.unwrap_or_default() {
            if rundown != 0 {
                unsafe { call_stdcall(rundown, &[value]) };
            }
        }
    }
    unsafe { os2::DosClose(h) };
    0
}

thunk!(__rpc_serve, serve, 1);

fn serve_call(h: u32, assoc: u32, number: u32, b: &[u8], allowed: &mut Vec<usize>) -> Res<Vec<u8>> {
    let id = b.get(..20).ok_or(RPC_X_BAD_STUB_DATA)?;
    let (spec, epv, callback) = SERVER
        .with(|s| {
            s.calls += 1;
            // The same interface and major version, not an older minor.
            let same = |i: &&Interface| {
                let x = unsafe { core::slice::from_raw_parts((i.spec + 4) as *const u8, 20) };
                x[..18] == id[..18] && x[18..] >= id[18..]
            };
            s.interfaces.iter().find(same).map(|i| (i.spec, i.epv, i.callback))
        })
        .ok_or(RPC_S_UNKNOWN_IF)?;
    if callback != 0 && !allowed.contains(&spec) {
        // The program's say on who may call.
        let t = unsafe { GetCurrentThreadId() };
        SERVED.with(|s| s.push((t, h, spec, assoc)));
        let rc = unsafe { call_stdcall(callback, &[spec, call_handle()]).0 } as u32;
        SERVED.with(|s| {
            if let Some(i) = s.iter().rposition(|e| e.0 == t) {
                s.remove(i);
            }
        });
        if rc != 0 {
            return Err(5);
        }
        allowed.push(spec);
    }
    dispatch(spec, epv, number, &b[20..], h, assoc)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcServerListen(_min: u32, _max: u32, dont_wait: u32) -> u32 {
    let mut stop = 0;
    unsafe { os2::DosCreateEventSem(core::ptr::null(), &mut stop, 0, 0) };
    let all = SERVER.with(|s| {
        if s.listening {
            return None;
        }
        s.listening = true;
        s.stop = stop;
        Some(s.endpoints.iter_mut().filter(|e| e.1 != 0).map(|e| (e.0.clone(), core::mem::take(&mut e.1))).collect::<Vec<_>>())
    });
    let Some(all) = all else {
        unsafe { os2::DosCloseEventSem(stop) };
        return RPC_S_ALREADY_LISTENING;
    };
    for (pipe, h) in all {
        listen_at(pipe, h);
    }
    if dont_wait == 0 { RpcMgmtWaitServerListen() } else { RPC_S_OK }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcMgmtWaitServerListen() -> u32 {
    let stop = SERVER.with(|s| if s.listening { s.stop } else { 0 });
    if stop == 0 {
        return RPC_S_NOT_LISTENING;
    }
    unsafe { os2::DosWaitEventSem(stop, u32::MAX) };
    RPC_S_OK
}

/// Stops this process's server (of another's nothing is asked).
#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcMgmtStopServerListening(h: usize) -> u32 {
    if h != 0 {
        return 5;
    }
    SERVER.with(|s| {
        if !s.listening {
            return RPC_S_NOT_LISTENING;
        }
        s.listening = false;
        unsafe { os2::DosPostEventSem(s.stop) };
        RPC_S_OK
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcMgmtIsServerListening(h: usize) -> u32 {
    if h == 0 {
        return if SERVER.with(|s| s.listening) { RPC_S_OK } else { RPC_S_NOT_LISTENING };
    }
    let Some(x) = (unsafe { handle(h, BINDING) }) else { return RPC_S_INVALID_BINDING };
    let (pipe, assoc, idle) = x.b.with(|b| (b.pipe.clone(), b.assoc, !b.idle.is_empty()));
    if idle {
        return RPC_S_OK;
    }
    match connect(&pipe, assoc) {
        Ok(c) => {
            x.b.with(|b| b.idle.push(c));
            RPC_S_OK
        }
        Err(_) => RPC_S_NOT_LISTENING,
    }
}

/// This process's calls: RPC_STATS_VECTOR (calls in and out, packets in
/// and out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcMgmtInqStats(_h: usize, out: *mut *mut u32) -> u32 {
    let p = CoTaskMemAlloc(20) as *mut u32;
    if p.is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    let n = SERVER.with(|s| s.calls);
    unsafe {
        for (i, v) in [4, n, 0, n, n].into_iter().enumerate() {
            *p.add(i) = v;
        }
        *out = p;
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcMgmtStatsVectorFree(p: *mut *mut u32) -> u32 {
    unsafe {
        CoTaskMemFree(*p as *mut u8);
        *p = core::ptr::null_mut();
    }
    RPC_S_OK
}

fn impersonate(on: bool) -> u32 {
    // (The TEB's IsImpersonating, for W32ADV's OpenThreadToken.)
        unsafe {
        #[cfg(target_arch = "x86")]
        core::arch::asm!("mov fs:[0xf9c], {}", in(reg) on as u32, options(nostack, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov gs:[0x179c], {:e}", in(reg) on as u32, options(nostack, preserves_flags));
    }
    RPC_S_OK
}

/// (Programs all run as the one user.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcImpersonateClient(_h: usize) -> u32 {
    if serving().is_some() { impersonate(true) } else { RPC_S_NO_CALL_ACTIVE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcRevertToSelf() -> u32 {
    impersonate(false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RpcRevertToSelfEx(_h: usize) -> u32 {
    impersonate(false)
}

/// The client as authenticated by NTLM, its calls private (a local one).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcBindingInqAuthClientW(_h: usize, privs: *mut usize, name: *mut *mut u16, level: *mut u32, svc: *mut u32, authz: *mut u32) -> u32 {
    if serving().is_none() {
        return RPC_S_NO_CALL_ACTIVE;
    }
    static USER: [u16; 5] = [b'U' as u16, b'S' as u16, b'E' as u16, b'R' as u16, 0];
    unsafe {
        if !privs.is_null() {
            *privs = USER.as_ptr() as usize;
        }
        if !name.is_null() {
            *name = core::ptr::null_mut();
        }
        for (p, v) in [(level, 6), (svc, 10), (authz, 0)] {
            if !p.is_null() {
                *p = v;
            }
        }
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NdrOleAllocate(n: usize) -> usize {
    CoTaskMemAlloc(n) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NdrOleFree(p: usize) {
    CoTaskMemFree(p as *mut u8);
}
