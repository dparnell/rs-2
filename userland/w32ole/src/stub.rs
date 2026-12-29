//! Stubs: the objects of this process that other processes have
//! references to, and the calls to them (rpc.rs brings the requests, on
//! the object's apartment thread). Each stub keeps its object (its
//! IUnknown) while other processes hold references to it; it is known
//! by a number, its oid.
//!
//! A call's request: the oid, the interface and the vtable slot, then
//! the arguments as proxy.rs wrote them; its reply: the HRESULT (or the
//! function's result), what the thread's error info said when it failed,
//! then the [out] values.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_ICLASSFACTORY_, IID_IDISPATCH, IID_IUNKNOWN};
use crate::invoke::{call_stdcall, kind_of, DispParams, Kind, DISP_E_EXCEPTION};
use crate::proxy::{describe, Shape};
use crate::rpc::{OP_CALL, OP_QI, OP_RELEASE};
use crate::typelib::{PARAMFLAG_FIN, PARAMFLAG_FOUT, TDesc, VT_HRESULT};
use crate::variant::{self, Variant, VT_BYREF, VT_EMPTY};
use crate::wire::{self, Rd, Res, W};
use crate::{call_method, query, Global, E_NOINTERFACE, E_NOTIMPL, S_OK};

struct Stub {
    oid: u32,
    unk: usize,
    refs: u32,
    /// Those of `refs` that are the running object table's: they are no
    /// connections to the object.
    weak: u32,
    apt: u32,
}

static STUBS: Global<Vec<Stub>> = Global::new(Vec::new());
static NEXT: Global<u32> = Global::new(0);

/// A stub for an object (one more reference on it): its oid.
pub unsafe fn export(p: usize, apt: u32) -> Res<u32> {
    unsafe { export_as(p, apt, 0) }
}

/// The same for the running object table (`weak` 1): an object nobody
/// but the table refers to has no connection from outside.
pub unsafe fn export_as(p: usize, apt: u32, weak: u32) -> Res<u32> {
    let unk = unsafe { query(p, &IID_IUNKNOWN) };
    if unk == 0 {
        return Err(E_NOINTERFACE);
    }
    let (oid, extra, first) = STUBS.with(|s| {
        if let Some(st) = s.iter_mut().find(|st| st.unk == unk) {
            let first = weak == 0 && st.refs == st.weak;
            st.refs += 1;
            st.weak += weak;
            return (st.oid, true, first);
        }
        let oid = NEXT.with(|n| {
            *n += 1;
            *n
        });
        s.push(Stub { oid, unk, refs: 1, weak, apt });
        (oid, false, weak == 0)
    });
    if first {
        connection(unk, true, true);
    }
    if extra {
        unsafe { crate::release(unk) };
    }
    Ok(oid)
}

/// Tell an object that has IExternalConnection of its references from
/// outside: Office's servers end when the last one is gone.
pub fn connection(unk: usize, add: bool, last_closes: bool) {
    const IID_IEXTERNALCONNECTION: Guid = Guid::ole(0x19);
    const EXTCONN_STRONG: usize = 1;
    let c = unsafe { query(unk, &IID_IEXTERNALCONNECTION) };
    if c == 0 {
        return;
    }
    unsafe {
        if add {
            call_method(c, 3, &[EXTCONN_STRONG, 0]);
        } else {
            let left = call_method(c, 4, &[EXTCONN_STRONG, 0, last_closes as usize]);
            if crate::tracing() {
                crate::trace(format_args!("external connection released: {left} left"));
            }
        }
        crate::release(c);
    }
}

/// A stub's object as interface `iid` (a new reference).
pub unsafe fn local(oid: u32, iid: &Guid) -> Option<usize> {
    let unk = STUBS.with(|s| s.iter().find(|st| st.oid == oid).map(|st| st.unk))?;
    let p = unsafe { query(unk, iid) };
    (p != 0).then_some(p)
}

/// Give back `n` references on a stub (at none it lets its object go).
pub unsafe fn release(oid: u32, n: u32) {
    unsafe { release_as(oid, n, 0) }
}

/// Give back `n` references, `weak` of them the running object table's.
pub unsafe fn release_as(oid: u32, n: u32, weak: u32) {
    let gone = STUBS.with(|s| {
        let i = s.iter().position(|st| st.oid == oid)?;
        let had = s[i].refs > s[i].weak;
        s[i].weak = s[i].weak.saturating_sub(weak);
        s[i].refs = s[i].refs.saturating_sub(n).max(s[i].weak);
        if crate::tracing() {
            crate::trace(format_args!("stub {oid} ({:#x}): {n} references back, {} left", s[i].unk, s[i].refs));
        }
        let last = had && s[i].refs == s[i].weak;
        if s[i].refs == 0 {
            return Some((s.swap_remove(i).unk, last));
        }
        if last {
            unsafe { crate::add_ref(s[i].unk) };
            return Some((s[i].unk, true));
        }
        None
    });
    if let Some((unk, last)) = gone {
        if last {
            connection(unk, false, true);
        }
        unsafe { crate::release(unk) };
    }
}

/// CoDisconnectObject's work: the object's stub goes (other processes'
/// references to it are dead).
pub unsafe fn disconnect(p: usize) {
    let unk = unsafe { query(p, &IID_IUNKNOWN) };
    if unk == 0 {
        return;
    }
    let gone = STUBS.with(|s| s.iter().position(|st| st.unk == unk).map(|i| s.swap_remove(i)));
    unsafe { crate::release(unk) };
    if let Some(Stub { unk: u, refs, weak, .. }) = gone {
        if refs > weak {
            connection(u, false, true);
        }
        unsafe { crate::release(u) };
    }
}

#[allow(dead_code)]
pub fn apartment_of(oid: u32) -> Option<u32> {
    STUBS.with(|s| s.iter().find(|st| st.oid == oid).map(|st| st.apt))
}

/// A request: the reply's bytes.
pub unsafe fn handle(op: u32, r: &mut Rd) -> Option<Vec<u8>> {
    match op {
        OP_RELEASE => {
            let (Ok(oid), Ok(n)) = (r.u32(), r.u32()) else { return None };
            unsafe { release(oid, n) };
            None
        }
        OP_QI => {
            let (Ok(oid), Ok(iid)) = (r.u32(), r.guid()) else { return None };
            let mut w = W::default();
            match unsafe { local(oid, &iid) } {
                Some(p) => {
                    let mut body = W::default();
                    let res = unsafe { wire::put_iface(&mut body, p, &iid) };
                    unsafe { crate::release(p) };
                    match res {
                        Ok(()) => {
                            w.u32(S_OK);
                            w.0.extend_from_slice(&body.0);
                        }
                        Err(e) => w.u32(e),
                    }
                }
                None => w.u32(if STUBS.with(|s| s.iter().any(|st| st.oid == oid)) { E_NOINTERFACE } else { crate::rpc::RPC_E_DISCONNECTED }),
            }
            Some(w.0)
        }
        OP_CALL => {
            let (Ok(oid), Ok(iid), Ok(slot)) = (r.u32(), r.guid(), r.u32()) else { return None };
            // A status first: 0 the call ran (its reply follows), 1 it
            // did not (an HRESULT follows).
            let mut w = W::default();
            let Some(obj) = (unsafe { local(oid, &iid) }) else {
                w.u8(1);
                w.u32(crate::rpc::RPC_E_DISCONNECTED);
                return Some(w.0);
            };
            w.u8(0);
            let res = unsafe { call(obj, &iid, slot, r, &mut w) };
            unsafe { crate::release(obj) };
            if let Err(e) = res {
                if crate::tracing() {
                    crate::trace(format_args!("stub: call slot {slot} failed {e:#x}"));
                }
                w.0.clear();
                w.u8(1);
                w.u32(e);
            }
            Some(w.0)
        }
        _ => None,
    }
}

/// After a failed HRESULT: the thread's error info, if any.
fn put_error(w: &mut W, hr: u32) {
    if hr & 0x8000_0000 == 0 {
        return;
    }
    let mut info = 0;
    if unsafe { crate::errinfo::GetErrorInfo(0, &mut info) } == S_OK && info != 0 {
        let (g, src, desc, help, ctx) = unsafe { crate::errinfo::fields(info) };
        unsafe { crate::release(info) };
        w.u8(1);
        w.guid(&g);
        w.wstr(Some(&src));
        w.wstr(Some(&desc));
        w.wstr(Some(&help));
        w.u32(ctx);
    } else {
        w.u8(0);
    }
}

unsafe fn call(obj: usize, iid: &Guid, slot: u32, r: &mut Rd, w: &mut W) -> Res<()> {
    let shape = describe(iid);
    let dispatch = *iid == IID_IDISPATCH || matches!(shape, Some(Shape::Typed(d)) if d.dispatch) || matches!(shape, Some(Shape::Dispatch));
    if *iid == IID_ICLASSFACTORY_ {
        return unsafe { class_factory(obj, slot, r, w) };
    }
    if dispatch && (3..=6).contains(&slot) {
        return unsafe { dispatch_call(obj, slot, r, w) };
    }
    if let Some(Shape::Fixed(f)) = shape {
        return unsafe { crate::oleproxy::serve(f, obj, slot, r, w) };
    }
    let Some(Shape::Typed(d)) = shape else { return Err(E_NOTIMPL) };
    let Some(&(_, f)) = d.slots.iter().find(|s| s.0 as u32 == slot) else { return Err(E_NOTIMPL) };
    let lib = d.lib;
    let kinds: Vec<Kind> = f.params.iter().map(|p| kind_of(lib, &p.ty)).collect();
    let mut store: Vec<(Box<[u8]>, bool)> = Vec::new();
    let mut args = alloc::vec![obj];
    let mut failed = None;
    for (p, k) in f.params.iter().zip(&kinds) {
        let mut s = wire::new_storage(k);
        let sp = s.as_mut_ptr();
        let res = if let Kind::Ptr(inner) = k {
            match r.u8() {
                Ok(0) => {
                    args.push(0);
                    store.push((s, false));
                    continue;
                }
                Ok(_) => {
                    let mut t = wire::new_storage(inner);
                    let tp = t.as_mut_ptr();
                    let input = p.flags & PARAMFLAG_FIN != 0 || p.flags & (PARAMFLAG_FIN | PARAMFLAG_FOUT) == 0;
                    let res = if input { unsafe { wire::get_kind(r, inner, tp) } } else { Ok(()) };
                    // The pointer's storage (freed by free_kind).
                    let q = crate::alloc_zeroed(t.len());
                    unsafe { core::ptr::copy_nonoverlapping(tp, q, t.len()) };
                    unsafe { (sp as *mut usize).write(q as usize) };
                    args.push(q as usize);
                    res
                }
                Err(e) => Err(e),
            }
        } else {
            let res = unsafe { wire::get_kind(r, k, sp) };
            if k.by_address() {
                args.push(sp as usize);
            } else {
                args.extend((0..k.words()).map(|i| unsafe { (sp as *const usize).add(i).read_unaligned() }));
            }
            res
        };
        store.push((s, true));
        if let Err(e) = res {
            failed = Some(e);
            break;
        }
    }
    if let Some(e) = failed {
        for ((s, _), k) in store.iter_mut().zip(&kinds) {
            unsafe { wire::free_kind(k, s.as_mut_ptr()) };
        }
        return Err(e);
    }
    let fp = unsafe { *((*(obj as *const usize) + f.ovft as usize) as *const usize) };
    let eax = unsafe { call_stdcall(fp, &args).0 } as u32;
    w.u32(eax);
    if f.ret == TDesc::Vt(VT_HRESULT) {
        put_error(w, eax);
    }
    let mut res = Ok(());
    for ((p, k), (s, _)) in f.params.iter().zip(&kinds).zip(store.iter_mut()) {
        if let Kind::Ptr(inner) = k {
            let q = unsafe { (s.as_ptr() as *const usize).read() } as *const u8;
            if p.flags & PARAMFLAG_FOUT != 0 && !q.is_null() && res.is_ok() {
                res = unsafe { wire::put_kind(w, inner, q) };
            }
        }
    }
    for ((s, _), k) in store.iter_mut().zip(&kinds) {
        unsafe { wire::free_kind(k, s.as_mut_ptr()) };
    }
    res
}

unsafe fn class_factory(obj: usize, slot: u32, r: &mut Rd, w: &mut W) -> Res<()> {
    match slot {
        3 => {
            let riid = r.guid()?;
            let mut p = 0usize;
            let hr = unsafe { call_method(obj, 3, &[0, &riid as *const Guid as usize, &mut p as *mut usize as usize]) };
            w.u32(hr);
            put_error(w, hr);
            let res = if hr == S_OK { unsafe { wire::put_iface(w, p, &riid) } } else { Ok(()) };
            unsafe { crate::release(p) };
            res
        }
        4 => {
            let lock = r.u32()?;
            let hr = unsafe { call_method(obj, 4, &[lock as usize]) };
            w.u32(hr);
            put_error(w, hr);
            Ok(())
        }
        _ => Err(E_NOTIMPL),
    }
}

unsafe fn dispatch_call(obj: usize, slot: u32, r: &mut Rd, w: &mut W) -> Res<()> {
    match slot {
        3 => {
            let mut n = 0u32;
            let hr = unsafe { call_method(obj, 3, &[&mut n as *mut u32 as usize]) };
            w.u32(hr);
            put_error(w, hr);
            w.u32(n);
            Ok(())
        }
        4 => {
            let i = r.u32()?;
            let lcid = r.u32()?;
            let mut ti = 0usize;
            let hr = unsafe { call_method(obj, 4, &[i as usize, lcid as usize, &mut ti as *mut usize as usize]) };
            // A type info goes as its library and type: the other process
            // loads the library itself.
            match unsafe { crate::typeinfo::from_itypeinfo(ti) } {
                Some(t) if hr == S_OK => {
                    w.u32(S_OK);
                    put_error(w, S_OK);
                    w.guid(&t.lib.guid);
                    w.u16(t.lib.major);
                    w.u16(t.lib.minor);
                    w.guid(&t.info().guid);
                    w.wstr(Some(&t.lib.path));
                }
                _ => {
                    let e = if hr == S_OK { E_NOTIMPL } else { hr };
                    w.u32(e);
                    put_error(w, e);
                }
            }
            unsafe { crate::release(ti) };
            Ok(())
        }
        5 => {
            let riid = r.guid()?;
            let n = r.u32()? as usize;
            let mut names: Vec<Vec<u16>> = Vec::new();
            for _ in 0..n {
                let mut s = r.wstr()?.unwrap_or_default();
                s.push(0);
                names.push(s);
            }
            let lcid = r.u32()?;
            let ptrs: Vec<usize> = names.iter().map(|s| s.as_ptr() as usize).collect();
            let mut ids = alloc::vec![-1i32; n];
            let hr = unsafe { call_method(obj, 5, &[&riid as *const Guid as usize, ptrs.as_ptr() as usize, n, lcid as usize, ids.as_mut_ptr() as usize]) };
            w.u32(hr);
            put_error(w, hr);
            for id in ids {
                w.u32(id as u32);
            }
            Ok(())
        }
        6 => {
            let dispid = r.u32()?;
            let riid = r.guid()?;
            let lcid = r.u32()?;
            let flags = r.u32()?;
            let nargs = r.u32()? as usize;
            let nnamed = r.u32()? as usize;
            let mut args: Vec<Variant> = Vec::new();
            let mut bad = None;
            for _ in 0..nargs {
                match unsafe { wire::get_variant(r) } {
                    Ok(v) => args.push(v),
                    Err(e) => {
                        bad = Some(e);
                        break;
                    }
                }
            }
            let mut named = Vec::new();
            for _ in 0..nnamed {
                named.push(r.u32().unwrap_or(0));
            }
            let want = r.u8().unwrap_or(0);
            if let Some(e) = bad {
                for a in args.iter_mut() {
                    unsafe { wire::free_variant(a) };
                }
                return Err(e);
            }
            let dp = DispParams { args: args.as_mut_ptr() as usize, named: named.as_ptr() as usize, count: nargs as u32, named_count: nnamed as u32 };
            let mut res = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
            let mut exc = [0usize; 8];
            let mut argerr = 0u32;
            let hr = unsafe {
                call_method(obj, 6, &[
                    dispid as usize,
                    &riid as *const Guid as usize,
                    lcid as usize,
                    flags as usize,
                    &dp as *const DispParams as usize,
                    if want & 1 != 0 { &mut res as *mut Variant as usize } else { 0 },
                    if want & 2 != 0 { exc.as_mut_ptr() as usize } else { 0 },
                    if want & 4 != 0 { &mut argerr as *mut u32 as usize } else { 0 },
                ])
            };
            w.u32(hr);
            put_error(w, hr);
            let mut out = Ok(());
            if want & 1 != 0 {
                out = unsafe { wire::put_variant(w, &res) };
                unsafe { variant::VariantClear(&mut res) };
            }
            // By-reference arguments' new values.
            for a in &args {
                if out.is_ok() && a.vt & VT_BYREF != 0 {
                    let p = a.val as usize as *const u8;
                    w.u8(!p.is_null() as u8);
                    if !p.is_null() {
                        out = unsafe { wire::put_value(w, a.vt & !VT_BYREF, p) };
                    }
                }
            }
            if hr == DISP_E_EXCEPTION && want & 2 != 0 {
                // A deferred fill-in first.
                if exc[6] != 0 {
                    unsafe { call_stdcall(exc[6], &[exc.as_mut_ptr() as usize]) };
                }
                w.u8(1);
                w.u16(exc[0] as u16);
                for k in 1..4 {
                    w.bstr(exc[k] as *const u16);
                    unsafe { crate::bstr::SysFreeString(exc[k] as *mut u16) };
                }
                w.u32(exc[4] as u32);
                w.u32(exc[7] as u32);
            } else {
                w.u8(0);
            }
            w.u32(argerr);
            for a in args.iter_mut() {
                unsafe { wire::free_variant(a) };
            }
            out
        }
        _ => Err(E_NOTIMPL),
    }
}
