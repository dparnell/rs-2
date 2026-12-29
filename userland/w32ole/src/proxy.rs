//! Proxies: another process's object as seen here. One proxy manager per
//! object (its apartment window and oid) holds the references this
//! process has on the object's stub and counts the local ones; it has a
//! proxy per interface asked for. All proxies share one vtable of slot
//! thunks: a call through slot n comes to `proxy_call` with n and the
//! caller's arguments, and is written out as the interface's shape says:
//!
//! - IUnknown (QueryInterface asks the other process; AddRef and Release
//!   count here, the last Release gives the manager's references back);
//! - IDispatch (GetTypeInfoCount, GetTypeInfo, GetIDsOfNames, Invoke with
//!   VARIANT arguments, by-reference ones copied back);
//! - IClassFactory (CreateInstance, LockServer);
//! - ISupportErrorInfo (answered here: errors come with their info);
//! - an interface a type library describes (HKCR\Interface\{iid}\TypeLib,
//!   the universal marshaler's way): each vtable function's parameters by
//!   their types; slots 3-6 of one derived from IDispatch are IDispatch's;
//! - OLE's own interfaces (oleproxy.rs's tables).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_ICLASSFACTORY_, IID_IDISPATCH, IID_ISUPPORTERRORINFO, IID_IUNKNOWN};
use crate::invoke::{kind_of, Kind, DISP_E_EXCEPTION};
use crate::rpc::{request, ObjRef, OP_CALL, OP_QI, OP_RELEASE};
use crate::typelib::{interface_info, Func, TypeLib, PARAMFLAG_FIN, PARAMFLAG_FOUT, TDesc, TKIND_DISPATCH, VT_HRESULT};
use crate::variant::{self, Variant, VT_BYREF, VT_VARIANT};
use crate::wire::{self, Rd, Res, W};
use crate::{Global, E_INVALIDARG, E_NOINTERFACE, E_POINTER, E_UNEXPECTED, S_OK};

/// A type library interface's vtable.
pub struct Desc {
    pub lib: &'static TypeLib,
    pub slots: Vec<(u16, &'static Func)>,
    /// Derived from IDispatch (slots 3-6 are its).
    pub dispatch: bool,
}

#[derive(Clone, Copy)]
pub enum Shape {
    Unknown,
    Dispatch,
    ClassFactory,
    SupportErrorInfo,
    Typed(&'static Desc),
    /// One of OLE's own (oleproxy.rs).
    Fixed(&'static crate::oleproxy::Fixed),
}

static SHAPES: Global<Vec<(Guid, Option<Shape>)>> = Global::new(Vec::new());

/// How an interface's calls are written out (None: they cannot be).
pub fn describe(iid: &Guid) -> Option<Shape> {
    if *iid == IID_IUNKNOWN {
        return Some(Shape::Unknown);
    }
    if *iid == IID_IDISPATCH {
        return Some(Shape::Dispatch);
    }
    if *iid == IID_ICLASSFACTORY_ {
        return Some(Shape::ClassFactory);
    }
    if *iid == IID_ISUPPORTERRORINFO {
        return Some(Shape::SupportErrorInfo);
    }
    if let Some(f) = crate::oleproxy::find(iid) {
        return Some(Shape::Fixed(f));
    }
    if let Some(s) = SHAPES.with(|v| v.iter().find(|e| e.0 == *iid).map(|e| e.1)) {
        return s;
    }
    let shape = interface_info(iid).map(|(lib, i)| {
        let info = &lib.infos[i];
        if info.kind == TKIND_DISPATCH && !info.dual() {
            return Shape::Dispatch;
        }
        // Does it derive from IDispatch?
        let mut dispatch = false;
        let mut cur = Some((lib, i));
        for _ in 0..16 {
            let Some((l, k)) = cur else { break };
            if l.infos[k].guid == IID_IDISPATCH {
                dispatch = true;
                break;
            }
            cur = l.infos[k].impls.first().and_then(|&(h, _)| l.resolve(h)).map(|(a, b, _)| (a, b));
        }
        let d: &'static Desc = Box::leak(Box::new(Desc { lib, slots: lib.vtable(i), dispatch }));
        Shape::Typed(d)
    });
    SHAPES.with(|v| v.push((*iid, shape)));
    shape
}

// ---- Managers and proxies ----

pub struct Manager {
    r: ObjRef,
    /// References on the stub this process holds.
    held: u32,
    /// Local references (all its proxies').
    local: u32,
    proxies: Vec<*mut Proxy>,
}

#[repr(C)]
pub struct Proxy {
    vtbl: *const usize,
    mgr: *mut Manager,
    iid: Guid,
    shape: Shape,
}

static MANAGERS: Global<Vec<*mut Manager>> = Global::new(Vec::new());

const NSLOTS: usize = 512;

// (`mov eax, slot`, `jmp`: the same bytes in both modes.)
core::arch::global_asm!(
    ".balign 16",
    ".globl rs2_proxy_slots",
    "rs2_proxy_slots:",
    ".set rs2_slot, 0",
    ".rept 512",
    "movl $rs2_slot, %eax",
    "jmp rs2_proxy_tramp",
    ".balign 16",
    ".set rs2_slot, rs2_slot+1",
    ".endr",
    options(att_syntax),
);

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    // A proxy method: proxy_call(slot, args, fp), its arguments where the
    // caller has room for the four in registers, those as floating point
    // numbers at fp.
    ".globl rs2_proxy_tramp",
    ".def rs2_proxy_tramp; .scl 2; .type 32; .endef",
    ".seh_proc rs2_proxy_tramp",
    "rs2_proxy_tramp:",
    "mov [rsp + 8], rcx",
    "mov [rsp + 16], rdx",
    "mov [rsp + 24], r8",
    "mov [rsp + 32], r9",
    "sub rsp, 72",
    ".seh_stackalloc 72",
    ".seh_endprologue",
    "movsd [rsp + 32], xmm0",
    "movsd [rsp + 40], xmm1",
    "movsd [rsp + 48], xmm2",
    "movsd [rsp + 56], xmm3",
    "mov ecx, eax",
    "lea rdx, [rsp + 80]",
    "lea r8, [rsp + 32]",
    "call {f}",
    "mov eax, eax",
    "add rsp, 72",
    "ret",
    ".seh_endproc",
    f = sym proxy_call,
);

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // A proxy method: proxy_call(slot, &args) returns the result (EAX)
    // and the bytes of arguments to pop (EDX).
    ".globl rs2_proxy_tramp",
    "rs2_proxy_tramp:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "and esp, -16",
    "sub esp, 16",
    "mov [esp], eax",
    "lea ecx, [ebp+8]",
    "mov [esp+4], ecx",
    "call {f}",
    "mov ecx, edx",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "pop edx",
    "add esp, ecx",
    "jmp edx",
    f = sym proxy_call,
);

unsafe extern "C" {
    fn rs2_proxy_slots();
}

static VTBL: Global<usize> = Global::new(0);

/// A vtable of the slots' thunks (inproc.rs has one of its own).
pub fn slots() -> Vec<usize> {
    let base = rs2_proxy_slots as unsafe extern "C" fn() as usize;
    (0..NSLOTS).map(|k| base + 16 * k).collect()
}

fn vtbl() -> *const usize {
    VTBL.with(|v| {
        if *v == 0 {
            *v = Box::leak(slots().into_boxed_slice()).as_ptr() as usize;
        }
        *v as *const usize
    })
}

unsafe fn proxy_of(p: usize) -> Option<&'static Proxy> {
    if p == 0 || unsafe { *(p as *const *const usize) } != vtbl() {
        return None;
    }
    Some(unsafe { &*(p as *const Proxy) })
}

/// The object reference a proxy stands for.
pub unsafe fn remote_of(p: usize) -> Option<ObjRef> {
    let x = unsafe { proxy_of(p) }?;
    Some(unsafe { (*x.mgr).r })
}

/// A proxy of a manager for an interface (one more local reference).
fn proxy_for(m: *mut Manager, iid: &Guid, shape: Shape) -> usize {
    MANAGERS.with(|_| unsafe {
        (*m).local += 1;
        if let Some(&p) = (*m).proxies.iter().find(|&&p| (*p).iid == *iid) {
            return p as usize;
        }
        let p = Box::into_raw(Box::new(Proxy { vtbl: vtbl(), mgr: m, iid: *iid, shape }));
        (*m).proxies.push(p);
        p as usize
    })
}

/// An object reference from another process as a proxy (its reference
/// is the manager's now).
pub unsafe fn import(o: &ObjRef) -> Res<usize> {
    let shape = describe(&o.iid);
    let m = MANAGERS.with(|v| {
        if let Some(&m) = v.iter().find(|&&m| unsafe { (*m).r.apt == o.apt && (*m).r.oid == o.oid }) {
            unsafe { (*m).held += 1 };
            return m;
        }
        let m = Box::into_raw(Box::new(Manager { r: *o, held: 1, local: 0, proxies: Vec::new() }));
        v.push(m);
        m
    });
    match shape {
        Some(s) => Ok(proxy_for(m, &o.iid, s)),
        None => {
            if crate::tracing() {
                crate::trace(format_args!("no proxy for {}", alloc::string::String::from_utf16_lossy(&crate::com::guid_string(&o.iid))));
            }
            // An IUnknown proxy keeps the reference; it goes with it.
            let p = proxy_for(m, &IID_IUNKNOWN, Shape::Unknown);
            unsafe { pm_release(p as *mut Proxy) };
            Err(E_NOINTERFACE)
        }
    }
}

/// QueryInterface in the object's process: the interface pointer.
pub fn remote_query(r: &ObjRef, iid: &Guid) -> Res<usize> {
    let mut w = W::default();
    w.u32(r.oid);
    w.guid(iid);
    let reply = request(r.apt, r.pid, OP_QI, &w.0)?;
    let mut rd = Rd::new(&reply);
    let hr = rd.u32()?;
    if hr != S_OK {
        return Err(hr);
    }
    match unsafe { wire::get_iface(&mut rd) }? {
        0 => Err(E_NOINTERFACE),
        p => Ok(p),
    }
}

/// A new reference to an object of another process (for passing on).
pub fn fresh_ref(r: &ObjRef, iid: &Guid) -> Res<ObjRef> {
    let mut w = W::default();
    w.u32(r.oid);
    w.guid(iid);
    let reply = request(r.apt, r.pid, OP_QI, &w.0)?;
    let mut rd = Rd::new(&reply);
    let hr = rd.u32()?;
    if hr != S_OK {
        return Err(hr);
    }
    match rd.u8()? {
        0 => Err(E_NOINTERFACE),
        // An object that marshals itself: no reference to pass on.
        2 => Err(E_NOINTERFACE),
        _ => ObjRef::read(&mut rd),
    }
}

unsafe fn pm_add_ref(p: *mut Proxy) -> u32 {
    MANAGERS.with(|_| unsafe {
        (*(*p).mgr).local += 1;
        (*(*p).mgr).local
    })
}

unsafe fn pm_release(p: *mut Proxy) -> u32 {
    let m = unsafe { (*p).mgr };
    let gone = MANAGERS.with(|v| unsafe {
        (*m).local = (*m).local.saturating_sub(1);
        if (*m).local == 0 {
            v.retain(|&x| x != m);
            true
        } else {
            false
        }
    });
    if !gone {
        return unsafe { (*m).local };
    }
    let mgr = unsafe { Box::from_raw(m) };
    let mut w = W::default();
    w.u32(mgr.r.oid);
    w.u32(mgr.held);
    crate::rpc::post(mgr.r.apt, mgr.r.pid, OP_RELEASE, &w.0);
    for &x in &mgr.proxies {
        drop(unsafe { Box::from_raw(x) });
    }
    0
}

unsafe fn pm_query(p: &Proxy, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let g = unsafe { *iid };
    let m = p.mgr;
    // Its own interfaces, IUnknown (the identity) and ISupportErrorInfo
    // are answered here.
    if let Some(x) = MANAGERS.with(|_| unsafe { (*m).proxies.iter().find(|&&x| (*x).iid == g).copied() }) {
        unsafe { pm_add_ref(x) };
        unsafe { *out = x as usize };
        return S_OK;
    }
    if g == IID_IUNKNOWN || g == IID_ISUPPORTERRORINFO {
        unsafe { *out = proxy_for(m, &g, describe(&g).unwrap_or(Shape::Unknown)) };
        return S_OK;
    }
    if g == crate::inproc::IID_IMARSHAL {
        unsafe { *out = crate::inproc::std_marshal(p as *const Proxy as usize) };
        return S_OK;
    }
    // The marshaling machinery's other interfaces: none.
    if g.d2 == 0 && g.d3 == 0 && g.d4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46] && g.d1 < 0x40 && g.d1 != 1 && describe(&g).is_none() {
        return E_NOINTERFACE;
    }
    match remote_query(unsafe { &(*m).r }, &g) {
        Ok(x) => {
            unsafe { *out = x };
            S_OK
        }
        Err(e) => e,
    }
}

/// The reply's error info (after a failed HRESULT): the thread's now.
fn take_error(rd: &mut Rd, hr: u32) {
    if hr & 0x8000_0000 == 0 {
        return;
    }
    if rd.u8().unwrap_or(0) == 0 {
        unsafe { crate::errinfo::SetErrorInfo(0, 0) };
        return;
    }
    let (Ok(g), Ok(src), Ok(desc), Ok(help), Ok(ctx)) = (rd.guid(), rd.wstr(), rd.wstr(), rd.wstr(), rd.u32()) else { return };
    let e = crate::errinfo::new_error(g, &src.unwrap_or_default(), &desc.unwrap_or_default(), &help.unwrap_or_default(), ctx);
    unsafe {
        crate::errinfo::SetErrorInfo(0, e);
        crate::release(e);
    }
}

/// Send a call: the reply (after its status: an HRESULT error if the
/// call did not run).
fn send_call(p: &Proxy, slot: u32, body: &[u8]) -> Res<Vec<u8>> {
    let m = unsafe { &*p.mgr };
    let mut w = W::default();
    w.u32(m.r.oid);
    w.guid(&p.iid);
    w.u32(slot);
    w.0.extend_from_slice(body);
    let reply = request(m.r.apt, m.r.pid, OP_CALL, &w.0)?;
    let mut rd = Rd::new(&reply);
    if rd.u8()? != 0 {
        return Err(rd.u32()?);
    }
    Ok(reply[1..].to_vec())
}

/// A proxy's method: (result, bytes of arguments to pop).
/// (In Win64 those are nobody's to pop; `fp`: the first four arguments
/// if they are floating point numbers.)
extern "C" fn proxy_call(slot: u32, args: *mut usize, fp: *const u64) -> u64 {
    if unsafe { crate::inproc::is_proxy(*args) } {
        let (r, n) = unsafe { crate::inproc::call(slot, args, fp) };
        return (r as u64) | (((n as u64 + 1) * 4) << 32);
    }
    let this = unsafe { *args } as *mut Proxy;
    let a = |i: usize| unsafe { *args.add(i + 1) };
    let p = unsafe { &*this };
    let (r, n): (u32, usize) = match slot {
        0 => (unsafe { pm_query(p, a(0) as *const Guid, a(1) as *mut usize) }, 2),
        1 => (unsafe { pm_add_ref(this) }, 0),
        2 => (unsafe { pm_release(this) }, 0),
        _ => match p.shape {
            Shape::Dispatch => dispatch(p, slot, &a),
            Shape::Typed(d) if d.dispatch && (3..=6).contains(&slot) => dispatch(p, slot, &a),
            Shape::ClassFactory => class_factory(p, slot, &a),
            Shape::SupportErrorInfo if slot == 3 => (S_OK, 1),
            Shape::Fixed(f) => crate::oleproxy::call(f, slot, &a, &|b| send_call(p, slot, b)),
            Shape::Typed(d) => match d.slots.iter().find(|s| s.0 as u32 == slot) {
                Some(&(_, f)) => typed(p, d, f, slot, args, fp),
                None => (E_UNEXPECTED, 0),
            },
            _ => (E_UNEXPECTED, 0),
        },
    };
    (r as u64) | (((n as u64 + 1) * 4) << 32)
}

fn class_factory(p: &Proxy, slot: u32, a: &dyn Fn(usize) -> usize) -> (u32, usize) {
    match slot {
        3 => {
            // CreateInstance(outer, riid, ppv)
            let out = a(2) as *mut usize;
            if out.is_null() || a(1) == 0 {
                return (E_POINTER, 3);
            }
            unsafe { *out = 0 };
            if a(0) != 0 {
                return (0x8004_0110, 3); // CLASS_E_NOAGGREGATION
            }
            let riid = unsafe { *(a(1) as *const Guid) };
            let mut w = W::default();
            w.guid(&riid);
            let r = (|| -> Res<u32> {
                let reply = send_call(p, 3, &w.0)?;
                let mut rd = Rd::new(&reply);
                let hr = rd.u32()?;
                take_error(&mut rd, hr);
                if hr == S_OK {
                    unsafe { *out = wire::get_iface(&mut rd)? };
                }
                Ok(hr)
            })();
            (r.unwrap_or_else(|e| e), 3)
        }
        4 => {
            let mut w = W::default();
            w.u32(a(0) as u32);
            let r = send_call(p, 4, &w.0).and_then(|reply| {
                let mut rd = Rd::new(&reply);
                let hr = rd.u32()?;
                take_error(&mut rd, hr);
                Ok(hr)
            });
            (r.unwrap_or_else(|e| e), 1)
        }
        _ => (E_UNEXPECTED, 0),
    }
}

fn dispatch(p: &Proxy, slot: u32, a: &dyn Fn(usize) -> usize) -> (u32, usize) {
    match slot {
        3 => {
            let out = a(0) as *mut u32;
            let r = send_call(p, 3, &[]).and_then(|reply| {
                let mut rd = Rd::new(&reply);
                let hr = rd.u32()?;
                take_error(&mut rd, hr);
                let n = rd.u32()?;
                if !out.is_null() {
                    unsafe { *out = n };
                }
                Ok(hr)
            });
            (r.unwrap_or_else(|e| e), 1)
        }
        4 => {
            let out = a(2) as *mut usize;
            if out.is_null() {
                return (E_POINTER, 3);
            }
            unsafe { *out = 0 };
            let mut w = W::default();
            w.u32(a(0) as u32);
            w.u32(a(1) as u32);
            let r = send_call(p, 4, &w.0).and_then(|reply| {
                let mut rd = Rd::new(&reply);
                let hr = rd.u32()?;
                take_error(&mut rd, hr);
                if hr != S_OK {
                    return Ok(hr);
                }
                let (lg, ma, mi, tg, path) = (rd.guid()?, rd.u16()?, rd.u16()?, rd.guid()?, rd.wstr()?);
                let lib = crate::typelib::load_reg(&lg, ma, mi).or_else(|e| match &path {
                    Some(pth) => crate::typelib::load(pth),
                    None => Err(e),
                })?;
                let i = lib.find_guid(&tg).ok_or(crate::typelib::TYPE_E_ELEMENTNOTFOUND)?;
                unsafe { *out = crate::typeinfo::object(lib, i, false) };
                Ok(S_OK)
            });
            (r.unwrap_or_else(|e| e), 3)
        }
        5 => {
            // GetIDsOfNames(riid, names, n, lcid, ids)
            let n = a(2) as u32 as usize;
            let ids = a(4) as *mut i32;
            if a(1) == 0 || ids.is_null() {
                return (E_INVALIDARG, 5);
            }
            let mut w = W::default();
            w.guid(&if a(0) != 0 { unsafe { *(a(0) as *const Guid) } } else { Guid::NULL });
            w.u32(n as u32);
            for k in 0..n {
                let s = unsafe { *(a(1) as *const *const u16).add(k) };
                w.wstr(Some(unsafe { crate::wstr(s) }));
            }
            w.u32(a(3) as u32);
            let r = send_call(p, 5, &w.0).and_then(|reply| {
                let mut rd = Rd::new(&reply);
                let hr = rd.u32()?;
                take_error(&mut rd, hr);
                for k in 0..n {
                    unsafe { *ids.add(k) = rd.u32()? as i32 };
                }
                Ok(hr)
            });
            (r.unwrap_or_else(|e| e), 5)
        }
        6 => (invoke(p, a).unwrap_or_else(|e| e), 8),
        _ => (E_UNEXPECTED, 0),
    }
}

/// IDispatch::Invoke(dispid, riid, lcid, flags, params, result, excepinfo,
/// argerr) in the other process.
fn invoke(p: &Proxy, a: &dyn Fn(usize) -> usize) -> Res<u32> {
    let (args, named, n, nn) = if a(4) == 0 { (0, 0, 0, 0) } else { unsafe { crate::invoke::dispparams(a(4)) } };
    let arg = |k: usize| unsafe { &mut *((args as *mut Variant).add(k)) };
    let res = a(5) as *mut Variant;
    let exc = a(6) as *mut usize;
    let argerr = a(7) as *mut u32;
    let mut w = W::default();
    w.u32(a(0) as u32);
    w.guid(&if a(1) != 0 { unsafe { *(a(1) as *const Guid) } } else { Guid::NULL });
    w.u32(a(2) as u32);
    w.u32(a(3) as u32 & 0xffff);
    w.u32(n as u32);
    w.u32(nn as u32);
    for k in 0..n {
        unsafe { wire::put_variant(&mut w, arg(k))? };
    }
    for k in 0..nn {
        w.u32(unsafe { *(named as *const u32).add(k) });
    }
    w.u8((!res.is_null()) as u8 | ((!exc.is_null()) as u8) << 1 | ((!argerr.is_null()) as u8) << 2);
    if !res.is_null() {
        unsafe { variant::VariantInit(res) };
    }
    let reply = send_call(p, 6, &w.0)?;
    let mut rd = Rd::new(&reply);
    let hr = rd.u32()?;
    take_error(&mut rd, hr);
    if !res.is_null() {
        unsafe { *res = wire::get_variant(&mut rd)? };
    }
    // By-reference arguments: their new values where the caller's are.
    for k in 0..n {
        let v = arg(k);
        if v.vt & VT_BYREF != 0 && rd.u8()? != 0 {
            let base = v.vt & !VT_BYREF;
            let dst = v.val as usize as *mut u8;
            if !dst.is_null() {
                unsafe {
                    if base == VT_VARIANT {
                        variant::VariantClear(dst as *mut Variant);
                    } else {
                        variant::clear_value(base, dst);
                    }
                    wire::get_value(&mut rd, base, dst)?;
                }
            }
        }
    }
    if rd.u8()? != 0 {
        let code = rd.u16()?;
        let (s, d, h) = (rd.bstr()?, rd.bstr()?, rd.bstr()?);
        let (ctx, scode) = (rd.u32()?, rd.u32()?);
        if !exc.is_null() {
            unsafe {
                core::ptr::write_bytes(exc, 0, 8);
                *exc = code as usize;
                *exc.add(1) = s as usize;
                *exc.add(2) = d as usize;
                *exc.add(3) = h as usize;
                *exc.add(4) = ctx as usize;
                *exc.add(7) = scode as usize;
            }
        }
    }
    let ae = rd.u32()?;
    if !argerr.is_null() && hr != S_OK {
        unsafe { *argerr = ae };
    }
    let _ = DISP_E_EXCEPTION;
    Ok(hr)
}

/// A type library interface's function: its parameters from the stack.
fn typed(p: &Proxy, d: &Desc, f: &Func, slot: u32, args: *mut usize, fp: *const u64) -> (u32, usize) {
    let lib = d.lib;
    let kinds: Vec<Kind> = f.params.iter().map(|q| kind_of(lib, &q.ty)).collect();
    // Where each parameter is on the stack (in words after `this`).
    let mut at = Vec::new();
    let mut pos = 1usize;
    for k in &kinds {
        if crate::PTR == 8 && pos < 4 && k.float().is_some() {
            unsafe { *args.add(pos) = *fp.add(pos) as usize };
        }
        at.push(pos);
        pos += k.words();
    }
    let words = pos - 1;
    let stack = |i: usize| unsafe {
        let p = args.add(at[i]);
        if kinds[i].by_address() { *p as *const u8 } else { p as *const u8 }
    };
    let hresult = f.ret == TDesc::Vt(VT_HRESULT);
    // [out] values start empty (they stay so if the call fails).
    for (i, (q, k)) in f.params.iter().zip(&kinds).enumerate() {
        if let Kind::Ptr(inner) = k {
            let dst = unsafe { *(stack(i) as *const usize) } as *mut u8;
            if !dst.is_null() && q.flags & (PARAMFLAG_FIN | PARAMFLAG_FOUT) == PARAMFLAG_FOUT {
                unsafe { core::ptr::write_bytes(dst, 0, wire::storage(inner)) };
            }
        }
    }
    let r = (|| -> Res<u32> {
        let mut w = W::default();
        for (i, (q, k)) in f.params.iter().zip(&kinds).enumerate() {
            if let Kind::Ptr(inner) = k {
                let ptr = unsafe { *(stack(i) as *const usize) } as *const u8;
                w.u8(!ptr.is_null() as u8);
                let input = q.flags & PARAMFLAG_FIN != 0 || q.flags & (PARAMFLAG_FIN | PARAMFLAG_FOUT) == 0;
                if !ptr.is_null() && input {
                    unsafe { wire::put_kind(&mut w, inner, ptr)? };
                }
            } else {
                unsafe { wire::put_kind(&mut w, k, stack(i))? };
            }
        }
        let reply = send_call(p, slot, &w.0)?;
        let mut rd = Rd::new(&reply);
        let ret = rd.u32()?;
        if hresult {
            take_error(&mut rd, ret);
        }
        for (i, (q, k)) in f.params.iter().zip(&kinds).enumerate() {
            if let Kind::Ptr(inner) = k {
                let dst = unsafe { *(stack(i) as *const usize) } as *mut u8;
                if q.flags & PARAMFLAG_FOUT != 0 && !dst.is_null() {
                    if q.flags & PARAMFLAG_FIN != 0 {
                        // In and out: the old value goes.
                        unsafe {
                            if **inner == Kind::Variant {
                                variant::VariantClear(dst as *mut Variant);
                            } else {
                                wire::free_kind(inner, dst);
                            }
                        }
                    }
                    unsafe { wire::get_kind(&mut rd, inner, dst)? };
                }
            }
        }
        Ok(ret)
    })();
    let ret = match r {
        Ok(v) => v,
        Err(e) => {
            if crate::tracing() {
                crate::trace(format_args!("proxy call slot {slot}: {e:#x}"));
            }
            if hresult { e } else { 0 }
        }
    };
    (ret, words)
}

#[allow(dead_code)]
fn _unused() {
    let _ = (E_INVALIDARG, VT_VARIANT);
}
