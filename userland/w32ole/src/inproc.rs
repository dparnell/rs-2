//! Calls between the apartments of one process. An object a thread in a
//! single-threaded apartment made is called on that thread only: what
//! another apartment gets of it (by CoMarshalInterface for another
//! thread, the global interface table, or an argument of a call) is a
//! proxy from here, whose calls are sent to the apartment's window
//! (rpc.rs) and made there. The multi-threaded apartment's objects have
//! proxies in the others too, whose calls its worker threads make: the
//! objects' threads are not to meet the caller's objects without proxies.
//! Visual Studio's debugger has its events in one apartment, the engine
//! in the multi-threaded one, and the IDE's objects in a third.
//!
//! As both ends share their memory nothing is written out: the caller's
//! arguments are copied as they are on the stack, and the method's own
//! `ret` tells how many it has. Only the interface pointers among them
//! (or in what they point to) must become proxies on the way. Where they
//! are is said by the interface's description: a table here, oleproxy.rs's,
//! its type library, or the format strings of the proxy DLL registered
//! for it (MIDL's, read by ndr.rs). As on Windows a proxy does not have
//! an interface with none, even when its object does: programs ask for
//! private ones to know whether an object is truly their own.
//!
//! Objects any thread may call have no proxies: those with the
//! free-threaded marshaler, W32OLE's own.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{guid_string, Guid, IID_ICLASSFACTORY_ as IID_ICLASSFACTORY, IID_IDISPATCH, IID_IUNKNOWN};
use crate::context::{self, Context};
use crate::invoke::{kind_of, Kind};
use crate::ndr::{self, ptrat, putptr, u16at, u32at, u8at};
use crate::oleproxy::{Fixed, P};
use crate::proxy::{describe, Desc, Shape};
use crate::rpcrt::{param, proc_at, PF_IN, PF_OUT, PF_RETURN};
use crate::typelib::{PARAMFLAG_FIN, PARAMFLAG_FOUT};
use crate::PTR;
use crate::{add_ref, call_method, query, release, thunk, Global, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, S_OK};

const RPC_E_DISCONNECTED: u32 = crate::rpc::RPC_E_DISCONNECTED;

// ---- What interfaces look like ----

/// A parameter, as far as it matters here.
#[derive(Clone, Copy)]
enum Q {
    D,
    In(Guid),
    Out(Guid),
    /// An [out] pointer of the interface the IID parameter `.0` says.
    OutAny(usize),
    /// An array of [out] ones, as many as parameter `.0` says; the one
    /// after the array tells how many came.
    Outs(usize, Guid),
}

const SERVICEPROVIDER: Guid = Guid { d1: 0x6d51_40c1, d2: 0x7436, d3: 0x11ce, d4: [0x80, 0x34, 0, 0xaa, 0, 0x60, 0x09, 0xfa] };
const OBJECTWITHSITE: Guid = Guid { d1: 0xfc48_01a3, d2: 0x2ba9, d3: 0x11cf, d4: [0xa2, 0x29, 0, 0xaa, 0, 0x3d, 0x73, 0x52] };
const ENUMUNKNOWN: Guid = Guid::ole(0x100);

/// IConnectionPointContainer and its kin: B196B2xx-BAB1-101A-B69C-00AA00341D07.
const fn connection(n: u32) -> Guid {
    Guid { d1: 0xb196_b200 | n, d2: 0xbab1, d3: 0x101a, d4: [0xb6, 0x9c, 0, 0xaa, 0, 0x34, 0x1d, 0x07] }
}

const STREAM: Guid = Guid::ole(0x0c);
const DATAOBJECT: Guid = Guid::ole(0x10e);
/// The IIDs of IPropertyBag, IPersistPropertyBag and IErrorLog.
const fn bag(d1: u32, d2: u16) -> Guid {
    Guid { d1, d2, d3: 0x11ce, d4: [0x81, 0x35, 0, 0xaa, 0, 0x4b, 0xb8, 0x51] }
}
const PROPERTYBAG: Guid = bag(0x5527_2a00, 0x42cb);
const ERRORLOG: Guid = bag(0x3127_ca40, 0x446e);

/// Those Windows has proxies for that neither oleproxy.rs nor a type
/// library describes.
static TABLE: [(Guid, &[&[Q]]); 21] = [
    // IOleWindow, IOleInPlaceObject, IOleInPlaceSite.
    (Guid::ole(0x114), &[&[Q::D], &[Q::D]]),
    (Guid::ole(0x113), &[&[Q::D], &[Q::D], &[], &[], &[Q::D, Q::D], &[]]),
    (
        Guid::ole(0x119),
        &[
            &[Q::D],
            &[Q::D],
            &[],
            &[],
            &[],
            &[Q::Out(Guid::ole(0x116)), Q::Out(Guid::ole(0x115)), Q::D, Q::D, Q::D],
            &[Q::D, Q::D],
            &[Q::D],
            &[],
            &[],
            &[],
            &[Q::D],
        ],
    ),
    // IOleCommandTarget.
    (Guid { d1: 0xb722_bccb, d2: 0x4e68, d3: 0x101b, d4: [0xa2, 0xbc, 0, 0xaa, 0, 0x40, 0x47, 0x70] }, &[&[Q::D; 4], &[Q::D; 5]]),
    // IDropTarget, IDropSource.
    (Guid::ole(0x122), &[&[Q::In(DATAOBJECT), Q::D, Q::D, Q::D, Q::D], &[Q::D; 4], &[], &[Q::In(DATAOBJECT), Q::D, Q::D, Q::D, Q::D]]),
    (Guid::ole(0x121), &[&[Q::D; 2], &[Q::D]]),
    (PROPERTYBAG, &[&[Q::D, Q::D, Q::In(ERRORLOG)], &[Q::D; 2]]),
    (ERRORLOG, &[&[Q::D; 2]]),
    // IPersistPropertyBag, IPersistStreamInit.
    (bag(0x37d8_4f60, 0x42cb), &[&[Q::D], &[], &[Q::In(PROPERTYBAG), Q::In(ERRORLOG)], &[Q::In(PROPERTYBAG), Q::D, Q::D]]),
    (
        Guid { d1: 0x7fd5_2380, d2: 0x4e07, d3: 0x101b, d4: [0xae, 0x2d, 0x08, 0, 0x2b, 0x2e, 0xc7, 0x13] },
        &[&[Q::D], &[], &[Q::In(STREAM)], &[Q::In(STREAM), Q::D], &[Q::D], &[]],
    ),
    // IObjectSafety, ISpecifyPropertyPages, IProvideClassInfo.
    (Guid { d1: 0xcb5b_dc81, d2: 0x93c1, d3: 0x11cf, d4: [0x8f, 0x20, 0, 0x80, 0x5f, 0x2c, 0xd0, 0x64] }, &[&[Q::D; 3], &[Q::D; 3]]),
    (Guid { d2: 0xbab4, ..connection(0x8b) }, &[&[Q::D]]),
    (Guid { d2: 0xbab4, ..connection(0x83) }, &[&[Q::Out(Guid::ole(0x20401))]]),
    // IManagedObject (.NET's).
    (Guid { d1: 0xc3fc_c19e, d2: 0xa970, d3: 0x11d2, d4: [0x8b, 0x5a, 0, 0xa0, 0xc9, 0xb7, 0xc9, 0xc4] }, &[&[Q::D], &[Q::D; 3]]),
    (IID_ICLASSFACTORY, &[&[Q::In(IID_IUNKNOWN), Q::D, Q::OutAny(1)], &[Q::D]]),
    (SERVICEPROVIDER, &[&[Q::D, Q::D, Q::OutAny(1)]]),
    (OBJECTWITHSITE, &[&[Q::In(IID_IUNKNOWN)], &[Q::D, Q::OutAny(0)]]),
    (ENUMUNKNOWN, &[&[Q::D, Q::Outs(0, IID_IUNKNOWN), Q::D], &[Q::D], &[], &[Q::Out(ENUMUNKNOWN)]]),
    // IConnectionPointContainer, IConnectionPoint, IEnumConnectionPoints.
    (connection(0x84), &[&[Q::Out(connection(0x85))], &[Q::D, Q::Out(connection(0x86))]]),
    (connection(0x86), &[&[Q::D], &[Q::Out(connection(0x84))], &[Q::In(IID_IUNKNOWN), Q::D], &[Q::D], &[Q::D]]),
    (connection(0x85), &[&[Q::D, Q::Outs(0, connection(0x86)), Q::D], &[Q::D], &[], &[Q::Out(connection(0x85))]]),
];

/// How an interface is described.
#[derive(Clone, Copy)]
enum Form {
    Nothing,
    Table(&'static [&'static [Q]]),
    Ole(&'static Fixed),
    Dispatch,
    Typed(&'static Desc),
    /// A proxy DLL's: its CInterfaceStubVtbl, and the interface it
    /// derives from when that is another DLL's.
    Ndr(usize, Option<Guid>),
}

static FORMS: Global<Vec<(Guid, Form)>> = Global::new(Vec::new());

fn name(iid: &Guid) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(&guid_string(iid))
}

fn form(iid: &Guid) -> Form {
    if let Some(f) = FORMS.with(|f| f.iter().find(|e| e.0 == *iid).map(|e| e.1)) {
        return f;
    }
    let f = find_form(iid);
    if matches!(f, Form::Nothing) && *iid != IID_IUNKNOWN && crate::tracing() {
        crate::trace(format_args!("no description of {}", name(iid)));
    }
    FORMS.with(|v| v.push((*iid, f)));
    f
}

fn find_form(iid: &Guid) -> Form {
    if *iid == IID_IUNKNOWN {
        return Form::Nothing;
    }
    if let Some(t) = TABLE.iter().find(|t| t.0 == *iid) {
        return Form::Table(t.1);
    }
    if let Some(f) = crate::oleproxy::find(iid) {
        return Form::Ole(f);
    }
    let mut k: Vec<u16> = "Interface\\".encode_utf16().collect();
    k.extend_from_slice(&guid_string(iid));
    k.extend("\\ProxyStubClsid32".encode_utf16());
    let ps = crate::com::own_proxy_class(iid).or_else(|| crate::sxs::proxy(iid));
    if let Some(ps) = ps.or_else(|| crate::typelib::reg_get(&k, "").and_then(|s| crate::com::parse_guid(&s))) {
        // (OLE Automation's two marshalers: the type library says.)
        if ps != Guid::ole(0x20424) && ps != Guid::ole(0x20420) {
            if let Some((v, base)) = unsafe { proxy_dll(&ps, iid) } {
                return Form::Ndr(v, base);
            }
        }
    }
    match describe(iid) {
        Some(Shape::Dispatch) => Form::Dispatch,
        Some(Shape::Typed(d)) => Form::Typed(d),
        _ => Form::Nothing,
    }
}

// ---- Proxy DLLs ----

const IID_IPSFACTORYBUFFER: Guid = Guid { d1: 0xd5f5_69d0, d2: 0x593b, d3: 0x101a, d4: [0xb5, 0x69, 0x08, 0, 0x2b, 0x2d, 0xbf, 0x7a] };

/// An interface's CInterfaceStubVtbl in the proxy DLL of class `ps`.
unsafe fn proxy_dll(ps: &Guid, iid: &Guid) -> Option<(usize, Option<Guid>)> {
    unsafe {
        let mut f = 0usize;
        if crate::com::CoGetClassObject(ps, 1, 0, &IID_IPSFACTORYBUFFER, &mut f) != S_OK || f == 0 {
            return None;
        }
        // (Another kind of proxy DLL, not MIDL's.)
        if ptrat(f) != PSFACTORY.ptr() as usize {
            release(f);
            return None;
        }
        // ProxyFileInfos: the proxies, the stubs, the names, the IIDs of
        // the base interfaces, a lookup routine, how many.
        let mut list = ptrat(f + PTR);
        while ptrat(list) != 0 {
            let file = ptrat(list);
            let (stubs, bases, n) = (ptrat(file + PTR), ptrat(file + 3 * PTR), u16at(file + 5 * PTR));
            for i in 0..n {
                let v = ptrat(stubs + PTR * i);
                if v != 0 && *(ptrat(v) as *const Guid) == *iid {
                    let base = if bases == 0 { 0 } else { ptrat(bases + PTR * i) };
                    return Some((v, (base != 0).then(|| *(base as *const Guid))));
                }
            }
            list += PTR;
        }
        None
    }
}

unsafe extern "stdcall" fn ps_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let known = *iid == IID_IUNKNOWN || *iid == IID_IPSFACTORYBUFFER;
        *out = if known { p } else { 0 };
        if known { S_OK } else { E_NOINTERFACE }
    }
}

unsafe extern "stdcall" fn ps_one(_p: usize) -> u32 {
    1
}

unsafe extern "stdcall" fn ps_no(_p: usize, _a: usize, _b: usize, _c: usize, _d: usize) -> u32 {
    E_FAIL
}

unsafe extern "stdcall" fn ps_no_stub(_p: usize, _a: usize, _b: usize, _c: usize) -> u32 {
    E_FAIL
}

thunk!(__ps_query, ps_query, 3);
thunk!(__ps_one, ps_one, 1);
thunk!(__ps_no, ps_no, 5);
thunk!(__ps_no_stub, ps_no_stub, 4);

static PSFACTORY: crate::typeinfo::Vtbl<5> = crate::typeinfo::Vtbl([__ps_query, __ps_one, __ps_one, __ps_no, __ps_no_stub]);

/// NdrDllGetClassObject: a MIDL-made proxy DLL's DllGetClassObject. Its
/// CStdPSFactoryBuffer gets the vtable and the DLL's interfaces; what
/// makes proxies here reads them (`proxy_dll`).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NdrDllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut usize, files: usize, own: *const Guid, factory: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() || clsid.is_null() || factory.is_null() || files == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *out = 0;
        // (A DLL without a class of its own goes by its first interface.)
        let own = if own.is_null() { ptrat(ptrat(ptrat(ptrat(files) + PTR))) as *const Guid } else { own };
        if *clsid != *own {
            return 0x8004_0111; // CLASS_E_CLASSNOTAVAILABLE
        }
        *factory.add(1) = files;
        *factory = PSFACTORY.ptr() as usize;
        ps_query(factory as usize, iid, out)
    }
}

/// NdrDllCanUnloadNow: descriptions of the DLL's are kept.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NdrDllCanUnloadNow(_factory: usize) -> u32 {
    1
}

// ---- The interface pointers of a call ----

type Visit<'a> = &'a mut dyn FnMut(usize, &Guid, bool);

/// Each variable with an interface pointer a call of method `slot` has
/// (the arguments at `st`, the object first): those that go in, or come
/// out. `f` gets its place, the interface and whether it goes both ways.
unsafe fn each(form: Form, slot: u32, st: usize, out: bool, f: Visit) {
    unsafe {
        match form {
            Form::Nothing => {}
            Form::Table(t) => {
                let Some(m) = t.get(slot as usize - 3) else { return };
                each_q(m, st, out, f);
            }
            Form::Ole(t) => {
                let Some(m) = t.methods.get(slot as usize - 3) else { return };
                let mut q = Vec::new();
                for p in *m {
                    match *p {
                        P::If(g) => q.push(Q::In(g)),
                        P::OutIf(g) => q.push(Q::Out(g)),
                        P::OutAny(k) => q.push(Q::OutAny(k)),
                        P::Q => q.extend([Q::D; 2].iter().take(8 / PTR)),
                        _ => q.push(Q::D),
                    }
                }
                each_q(&q, st, out, f);
            }
            Form::Dispatch => each_dispatch(slot, st, out, f),
            Form::Typed(d) if d.dispatch && (3..=6).contains(&slot) => each_dispatch(slot, st, out, f),
            Form::Typed(d) => each_typed(d, slot, st, out, f),
            Form::Ndr(v, base) => each_ndr(v, base, slot, st, out, f),
        }
    }
}

unsafe fn each_q(m: &[Q], st: usize, out: bool, f: Visit) {
    unsafe {
        let arg = |i: usize| ptrat(st + PTR + PTR * i);
        for (i, q) in m.iter().enumerate() {
            match *q {
                Q::In(g) if !out => f(st + PTR + PTR * i, &g, false),
                Q::Out(g) if out && arg(i) != 0 => f(arg(i), &g, false),
                Q::OutAny(k) if out && arg(i) != 0 && arg(k) != 0 => f(arg(i), &*(arg(k) as *const Guid), false),
                Q::Outs(k, g) if out && arg(i) != 0 => {
                    let asked = arg(k) as u32;
                    let n = if arg(i + 1) != 0 { u32at(arg(i + 1)) } else { asked };
                    for j in 0..n.min(asked) as usize {
                        f(arg(i) + PTR * j, &g, false);
                    }
                }
                _ => {}
            }
        }
    }
}

/// A VARIANT's, if it has one.
unsafe fn each_variant(p: usize, f: Visit) {
    unsafe {
        match if p == 0 { 0 } else { u16at(p) } {
            9 => f(p + 8, &IID_IDISPATCH, false),
            13 => f(p + 8, &IID_IUNKNOWN, false),
            // VT_VARIANT | VT_BYREF.
            0x400c => {
                let q = ptrat(p + 8);
                if q != 0 && u16at(q) & 0x4000 == 0 {
                    each_variant(q, f);
                }
            }
            _ => {}
        }
    }
}

unsafe fn each_dispatch(slot: u32, st: usize, out: bool, f: Visit) {
    unsafe {
        let arg = |i: usize| ptrat(st + PTR + PTR * i);
        match (slot, out) {
            // GetTypeInfo's is one of W32OLE's own, or nearly always.
            (6, false) if arg(4) != 0 => {
                let (args, _, n, _) = crate::invoke::dispparams(arg(4));
                for i in 0..n {
                    each_variant(args + size_of::<crate::variant::Variant>() * i, f);
                }
            }
            (6, true) => each_variant(arg(5), f),
            _ => {}
        }
    }
}

unsafe fn each_typed(d: &'static Desc, slot: u32, st: usize, out: bool, f: Visit) {
    unsafe {
        let Some(&(_, func)) = d.slots.iter().find(|s| s.0 as u32 == slot) else { return };
        let mut at = st + PTR;
        for p in &func.params {
            let k = kind_of(d.lib, &p.ty);
            let (goes, comes) = (p.flags & PARAMFLAG_FIN != 0 || p.flags & PARAMFLAG_FOUT == 0, p.flags & PARAMFLAG_FOUT != 0);
            match &k {
                Kind::Iface(g, _) if !out => f(at, g, false),
                Kind::Variant if !out => each_variant(if k.by_address() { ptrat(at) } else { at }, f),
                Kind::Ptr(inner) if ptrat(at) != 0 && if out { comes } else { goes } => match &**inner {
                    Kind::Iface(g, _) if !out || comes => f(ptrat(at), g, goes && comes),
                    Kind::Variant if !(goes && comes) => each_variant(ptrat(at), f),
                    _ => {}
                },
                _ => {}
            }
            at += PTR * k.words();
        }
    }
}

struct NoContexts;

impl ndr::Contexts for NoContexts {
    unsafe fn put(&mut self, _at: usize, _desc: usize, _w: &mut crate::wire::W) -> crate::wire::Res<()> {
        Ok(())
    }
    unsafe fn get(&mut self, _at: usize, _desc: usize, _r: &mut crate::wire::Rd) -> crate::wire::Res<()> {
        Ok(())
    }
}

unsafe fn each_ndr(v: usize, base: Option<Guid>, slot: u32, st: usize, out: bool, f: Visit) {
    unsafe {
        // CInterfaceStubHeader: the IID, the MIDL_SERVER_INFO, how many
        // methods.
        let (info, count) = (ptrat(v + PTR), u32at(v + 2 * PTR));
        if info == 0 || slot >= count {
            return;
        }
        let at = u16at(ptrat(info + 3 * PTR) + 2 * slot as usize);
        if at == 0xffff {
            // The base interface's.
            if let Some(b) = base {
                each(form(&b), slot, st, out, f);
            }
            return;
        }
        let stub = ptrat(info);
        let p = proc_at(ptrat(info + 2 * PTR) + at);
        let types = ptrat(stub + 8 * PTR);
        for i in 0..p.count {
            let (flags, t, at, by_ref) = param(&p, i, types, st);
            if flags & PF_RETURN != 0 || flags & if out { PF_OUT } else { PF_IN } == 0 {
                continue;
            }
            let both = flags & (PF_IN | PF_OUT) == PF_IN | PF_OUT;
            let at = if by_ref { ptrat(at) } else { at };
            if at == 0 {
                continue;
            }
            if !ndr::has_pointers(t) {
                continue;
            }
            let mut none = NoContexts;
            let mut found = |p: usize, g: &Guid| f(p, g, both);
            let mut c = ndr::Call { stub, stack: st, robust: p.robust, server: false, arena: Vec::new(), fresh: false, ctx: &mut none, visit: Some(&mut found) };
            // (What cannot be walked goes as it is.)
            let _ = c.put(t, at, at, &mut crate::wire::W::default());
        }
    }
}

/// The variables an [out] interface pointer comes back in are NULL
/// before the call, as MIDL's proxies make them.
unsafe fn clear(form: Form, slot: u32, st: usize) {
    unsafe {
        let arg = |i: usize| ptrat(st + PTR + PTR * i);
        match form {
            Form::Table(t) => {
                for (i, q) in t.get(slot as usize - 3).into_iter().flat_map(|m| m.iter()).enumerate() {
                    if matches!(q, Q::Out(_) | Q::OutAny(_)) && arg(i) != 0 {
                        putptr(arg(i), 0);
                    }
                }
            }
            Form::Ndr(v, base) => {
                let (info, count) = (ptrat(v + PTR), u32at(v + 2 * PTR));
                if info == 0 || slot >= count {
                    return;
                }
                let at = u16at(ptrat(info + 3 * PTR) + 2 * slot as usize);
                if at == 0xffff {
                    return base.map_or((), |b| clear(self::form(&b), slot, st));
                }
                let p = proc_at(ptrat(info + 2 * PTR) + at);
                let types = ptrat(ptrat(info) + 8 * PTR);
                for i in 0..p.count {
                    let (flags, t, at, by_ref) = param(&p, i, types, st);
                    if flags & (PF_IN | PF_OUT | PF_RETURN) == PF_OUT && by_ref && u8at(t) == 0x2f && ptrat(at) != 0 {
                        putptr(ptrat(at), 0);
                    }
                }
            }
            _ => {}
        }
    }
}

// ---- Proxies ----

struct Manager {
    /// The object's identity, and the apartment it lives in.
    unk: usize,
    home: *const Context,
    /// References to all its proxies.
    refs: u32,
    proxies: Vec<*mut Proxy>,
}

#[repr(C)]
struct Proxy {
    vtbl: *const usize,
    mgr: *mut Manager,
    iid: Guid,
    /// The interface pointer (a reference on it).
    ptr: usize,
}

static MANAGERS: Global<Vec<*mut Manager>> = Global::new(Vec::new());
static VTBL: Global<usize> = Global::new(0);

fn vtbl() -> *const usize {
    VTBL.with(|v| {
        if *v == 0 {
            *v = Box::leak(crate::proxy::slots().into_boxed_slice()).as_ptr() as usize;
        }
        *v as *const usize
    })
}

/// Is `p` one of these proxies?
pub unsafe fn is_proxy(p: usize) -> bool {
    p != 0 && unsafe { ptrat(p) } == vtbl() as usize
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.306"]
    fn DosQueryMem(p: usize, cb: *mut u32, flags: *mut u32) -> u32;
}

/// Is a function W32OLE's? (Its first section is the code.)
#[cfg(target_arch = "x86_64")]
fn ours(f: usize) -> bool {
    unsafe extern "C" {
        static __ImageBase: u8;
    }
    let base = &raw const __ImageBase as usize;
    unsafe {
        // The section headers follow the optional header, whose size the
        // PE header has at 20.
        let pe = base + u32at(base + 0x3c) as usize;
        let s = pe + 24 + u16at(pe + 20);
        let (size, at) = (u32at(s + 8) as usize, u32at(s + 12) as usize);
        (base + at..base + at + size).contains(&f)
    }
}

/// Is a function W32OLE's? (Its code is one object, _start at its head.)
#[cfg(target_arch = "x86")]
fn ours(f: usize) -> bool {
    static SIZE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let start = crate::_start as extern "C" fn(u32, u32) -> u32 as usize & !0xfff;
    let mut n = SIZE.load(core::sync::atomic::Ordering::Relaxed);
    if n == 0 {
        let mut flags = 0;
        n = u32::MAX;
        if unsafe { DosQueryMem(start, &mut n, &mut flags) } != 0 {
            return false;
        }
        n = core::hint::black_box(n);
        SIZE.store(n, core::sync::atomic::Ordering::Relaxed);
    }
    ((f - start.min(f)) as u32) < n && f >= start
}

/// May any thread call the object? W32OLE's own objects and proxies, and
/// those that say so with the free-threaded marshaler (or that marshal
/// themselves some other way: CoMarshalInterface asks those).
unsafe fn agile(p: usize) -> bool {
    unsafe {
        if ours(ptrat(ptrat(p))) || crate::proxy::remote_of(p).is_some() {
            return true;
        }
        let m = query(p, &IID_IMARSHAL);
        if m == 0 {
            return false;
        }
        let mut clsid = Guid::NULL;
        let hr = call_method(m, 3, &[&IID_IUNKNOWN as *const Guid as usize, p, 3, 0, 0, &mut clsid as *mut Guid as usize]);
        release(m);
        // CLSID_StdMarshal, and the standard marshaler's for handlers.
        hr == S_OK && clsid != Guid::ole(0x17) && clsid != Guid::NULL
    }
}

/// On the object's thread: what another apartment may have of `p` (a new
/// reference): a proxy, or the object itself if any thread may call it.
pub unsafe fn wrap(p: usize, iid: &Guid) -> usize {
    unsafe {
        add_ref(p);
        if is_proxy(p) {
            return p;
        }
        let Some(home) = context::apartment() else { return p };
        // (Windows could not pass on one nobody describes.)
        if agile(p) || *iid != IID_IUNKNOWN && matches!(form(iid), Form::Nothing) {
            return p;
        }
        let unk = query(p, &IID_IUNKNOWN);
        if unk == 0 {
            return p;
        }
        if crate::tracing() {
            crate::trace(format_args!("{:x} wraps {p:#x} {}", home as usize, name(iid)));
        }
        let table = vtbl();
        let (q, known, had) = MANAGERS.with(|v| {
            let found = v.iter().find(|&&m| (*m).unk == unk && (*m).home == home).copied();
            let m = found.unwrap_or_else(|| {
                let m = Box::into_raw(Box::new(Manager { unk, home, refs: 0, proxies: Vec::new() }));
                v.push(m);
                m
            });
            (*m).refs += 1;
            let old = (*m).proxies.iter().find(|&&q| (*q).iid == *iid).copied();
            let q = old.unwrap_or_else(|| {
                let q = Box::into_raw(Box::new(Proxy { vtbl: table, mgr: m, iid: *iid, ptr: p }));
                (*m).proxies.push(q);
                q
            });
            (q, found.is_some(), old.is_some())
        });
        if known {
            release(unk);
        }
        if had {
            release(p);
        }
        q as usize
    }
}

/// On the receiving thread: a pointer from `wrap` (its reference) as
/// this apartment may use it: the object itself if it lives here.
pub unsafe fn unwrap(q: usize) -> usize {
    unsafe {
        if !is_proxy(q) || (*(*(q as *const Proxy)).mgr).home != context::here() {
            return q;
        }
        let p = (*(q as *const Proxy)).ptr;
        add_ref(p);
        give_back(q as *mut Proxy);
        p
    }
}

unsafe fn take_one(p: *mut Proxy) -> u32 {
    MANAGERS.with(|_| unsafe {
        (*(*p).mgr).refs += 1;
        (*(*p).mgr).refs
    })
}

/// Release a proxy: with the last reference the object's own go, on its
/// thread.
unsafe fn give_back(p: *mut Proxy) -> u32 {
    unsafe {
        let m = (*p).mgr;
        let left = MANAGERS.with(|v| {
            (*m).refs -= 1;
            if (*m).refs == 0 {
                v.retain(|&x| x != m);
            }
            (*m).refs
        });
        if left != 0 {
            return left;
        }
        if (*m).home == context::here() {
            drop_manager(m as usize);
        } else if context::is_mta((*m).home) {
            crate::rpc::in_process(crate::rpc::WM_RS2OLE_DROP, m as usize);
        } else if let Some(w) = context::window_of((*m).home) {
            crate::rpc::post_message(w, crate::rpc::WM_RS2OLE_DROP, 0, m as usize);
        }
        0
    }
}

/// WM_RS2OLE_DROP: on the object's thread, its references given back.
pub unsafe fn drop_manager(m: usize) {
    unsafe {
        let m = Box::from_raw(m as *mut Manager);
        for &p in &m.proxies {
            release((*p).ptr);
            drop(Box::from_raw(p));
        }
        release(m.unk);
    }
}

const ARGS: usize = 48;

/// A call on its way: the caller waits while the object's thread makes
/// it.
struct Request {
    /// The function, its arguments (the object first) and how many of
    /// those on the caller's stack were copied.
    f: usize,
    args: [usize; ARGS],
    /// The first four if they are floating point numbers (Win64's XMM0
    /// to XMM3).
    fp: [u64; 4],
    n: u32,
    /// For a proxy's call: the interface's description, the method.
    form: Form,
    slot: u32,
    result: u32,
    /// The bytes of arguments the function took.
    took: u32,
    /// The [out] interface pointers, for the caller to `unwrap`.
    came: Vec<usize>,
    error: usize,
    done: bool,
    /// Tells a caller of the MTA that it is.
    event: u32,
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // u32 rs2_ole_measure(f, args, n, *bytes): calls the stdcall function
    // f with the n dwords at args pushed; bytes: how many it popped.
    ".globl rs2_ole_measure",
    "rs2_ole_measure:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov ecx, [ebp+16]",
    "mov esi, [ebp+12]",
    "lea esi, [esi+ecx*4]",
    "2:",
    "test ecx, ecx",
    "jz 3f",
    "sub esi, 4",
    "push dword ptr [esi]",
    "dec ecx",
    "jmp 2b",
    "3:",
    "mov ebx, esp",
    "call dword ptr [ebp+8]",
    "sub esp, ebx",
    "mov ecx, [ebp+20]",
    "mov [ecx], esp",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_ole_measure(f: usize, args: *const usize, n: u32, took: *mut u32) -> u32;
}

impl Request {
    /// Call the function here: its result and the bytes of arguments it
    /// took (which only the 32-bit convention needs to know).
    unsafe fn run(&mut self) -> (u32, u32) {
        #[cfg(target_arch = "x86")]
        unsafe {
            let mut took = 0;
            (rs2_ole_measure(self.f, self.args.as_ptr(), self.n, &mut took), took)
        }
        #[cfg(target_arch = "x86_64")]
        unsafe {
            (crate::invoke::call_fp(self.f, &self.args[..self.n as usize], &mut self.fp) as u32, 0)
        }
    }
}

/// WM_RS2OLE_HERE: make a call, on the object's thread.
pub unsafe fn serve(r: usize) {
    unsafe {
        let r = r as *mut Request;
        let (result, took) = (*r).run();
        if (*r).slot != 0 {
            if result & 0x8000_0000 == 0 {
                let st = (*r).args.as_ptr() as usize;
                each((*r).form, (*r).slot, st, true, &mut |at, iid, _| {
                    let p = ptrat(at);
                    if p != 0 {
                        let q = wrap(p, iid);
                        release(p);
                        putptr(at, q);
                        (*r).came.push(at);
                    }
                });
            } else {
                crate::errinfo::GetErrorInfo(0, &mut (*r).error);
            }
        }
        (*r).result = result;
        (*r).took = took;
        (*r).done = true;
    }
}

/// The same on one of the MTA's worker threads.
pub unsafe fn serve_mta(r: usize) {
    unsafe {
        let event = (*(r as *const Request)).event;
        serve(r);
        crate::rpc::signal(event);
    }
}

/// Have a call made in the object's apartment, answering calls to this
/// one while it lasts.
fn send(home: *const Context, r: &mut Request) -> bool {
    if context::is_mta(home) {
        let event = crate::rpc::new_event();
        r.event = event;
        if crate::rpc::in_process(crate::rpc::WM_RS2OLE_HERE, r as *mut Request as usize) {
            crate::rpc::wait_event(event);
        }
        crate::rpc::close_event(event);
        return core::hint::black_box(&*r).done;
    }
    if let Some(w) = context::window_of(home) {
        crate::rpc::send_message(w, crate::rpc::WM_RS2OLE_HERE, 0, r as *mut Request as usize);
    }
    core::hint::black_box(&*r).done
}

fn request(f: usize, form: Form, slot: u32) -> Request {
    Request { f, args: [0; ARGS], fp: [0; 4], n: 0, form, slot, result: RPC_E_DISCONNECTED, took: 0, came: Vec::new(), error: 0, done: false, event: 0 }
}

/// Call `f(data)` on an apartment's thread (IContextCallback).
pub fn call_in(home: *const Context, f: usize, data: usize) -> u32 {
    let mut r = request(f, Form::Nothing, 0);
    (r.args[0], r.n) = (data, 1);
    send(home, &mut r);
    r.result
}

/// What `class_in_mta` asks for.
#[repr(C)]
struct Class {
    f: usize,
    clsid: *const Guid,
    iid: *const Guid,
    got: usize,
}

/// On a worker of the multi-threaded apartment.
unsafe extern "stdcall" fn make_class(c: *mut Class) -> u32 {
    unsafe {
        let f: unsafe extern "stdcall" fn(*const Guid, *const Guid, *mut usize) -> u32 = core::mem::transmute((*c).f);
        let mut p = 0;
        let r = f((*c).clsid, (*c).iid, &mut p);
        if p != 0 {
            (*c).got = wrap(p, &*(*c).iid);
            release(p);
        }
        r
    }
}

thunk!(__stdm_make_class, make_class, 1);

/// A class object of a free-threaded class for a single-threaded
/// apartment: DllGetClassObject (`f`) called in the multi-threaded one,
/// where its objects are then made too, and proxies of them here.
pub unsafe fn class_in_mta(f: usize, clsid: *const Guid, iid: *const Guid, out: *mut usize) -> u32 {
    let mut c = Class { f, clsid, iid, got: 0 };
    let r = call_in(context::mta_context(), __stdm_make_class as unsafe extern "C" fn() as usize, &mut c as *mut Class as usize);
    let got = core::hint::black_box(&c).got;
    unsafe { *out = if got != 0 { unwrap(got) } else { 0 } };
    if crate::tracing() {
        crate::trace(format_args!("{} is free-threaded: made in the MTA, {got:#x}: {r:#x}", name(unsafe { &*clsid })));
    }
    r
}

/// How many words of arguments the stack has at `p`.
fn depth(p: *const usize) -> u32 {
    let base: usize;
    // (The TEB's StackBase.)
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, gs:[8]", out(reg) base, options(nostack, readonly, preserves_flags))
    };
    #[cfg(target_arch = "x86")]
    unsafe { core::arch::asm!("mov {}, fs:[4]", out(reg) base, options(nostack, readonly, preserves_flags)) };
    (base.saturating_sub(p as usize) / PTR).min(ARGS) as u32
}

/// Methods whose calls could not be made: the bytes of arguments such a
/// method takes, from a call that was.
static TOOK: Global<Vec<(Guid, u32, u32)>> = Global::new(Vec::new());

/// A proxy's method, from its slot's thunk (proxy.rs): (result, how many
/// arguments after the object).
pub unsafe fn call(slot: u32, args: *const usize, fp: *const u64) -> (u32, usize) {
    unsafe {
        let this = *args as *mut Proxy;
        let p = &*this;
        match slot {
            0 => return (query_proxy(p, *args.add(1), *args.add(2) as *mut usize), 2),
            1 => return (take_one(this), 0),
            2 => return (give_back(this), 0),
            _ => {}
        }
        let home = (*p.mgr).home;
        take_one(this);
        let form = form(&p.iid);
        let mut r = request(ptrat(ptrat(p.ptr) + PTR * slot as usize), form, slot);
        if PTR == 8 {
            r.fp = *(fp as *const [u64; 4]);
        }
        r.n = depth(args);
        core::ptr::copy_nonoverlapping(args, r.args.as_mut_ptr(), r.n as usize);
        r.args[0] = p.ptr;
        let st = r.args.as_ptr() as usize;
        let away = home != context::here();
        if crate::tracing() {
            crate::trace(format_args!("{:x}>{:x} {} method {slot}, {:#x} from {:#x}", context::here() as usize, home as usize, name(&p.iid), p.ptr, *args.sub(1)));
        }
        // (The place, what it had, the reference to give back.)
        let mut was: Vec<(usize, usize, usize)> = Vec::new();
        if away {
            clear(form, slot, st);
            each(form, slot, st, false, &mut |at, iid, both| {
                let a = ptrat(at);
                if crate::tracing() {
                    crate::trace(format_args!("{:x}>{:x} method {slot}: {a:#x} {} at {:#x}", context::here() as usize, home as usize, name(iid), at.wrapping_sub(st)));
                }
                if a == 0 {
                    return;
                }
                if is_proxy(a) && (*(*(a as *const Proxy)).mgr).home == home {
                    let o = (*(a as *const Proxy)).ptr;
                    if both {
                        add_ref(o);
                        release(a);
                    } else {
                        was.push((at, a, 0));
                    }
                    putptr(at, o);
                } else {
                    let q = wrap(a, iid);
                    if both {
                        release(a);
                    } else {
                        was.push((at, a, q));
                    }
                    putptr(at, q);
                }
            });
            send(home, &mut r);
        } else {
            (r.result, r.took) = r.run();
            r.done = true;
        }
        for &(at, a, q) in was.iter().rev() {
            putptr(at, a);
            if q != 0 {
                release(q);
            }
        }
        for &at in &r.came {
            putptr(at, unwrap(ptrat(at)));
        }
        if r.error != 0 || (away && r.result & 0x8000_0000 != 0) {
            crate::errinfo::SetErrorInfo(0, r.error);
            release(r.error);
        }
        if crate::tracing() {
            crate::trace(format_args!("{:x}>{:x} method {slot} of {:#x} {}: {:#x}, {} in, {} out{}", context::here() as usize, home as usize, p.ptr, name(&p.iid), r.result, was.len(), r.came.len(), if matches!(form, Form::Nothing) { " (no description)" } else { "" }));
        }
        let took = if r.done {
            let t = r.took;
            TOOK.with(|v| {
                if !v.iter().any(|e| e.0 == p.iid && e.1 == slot) {
                    v.push((p.iid, slot, t));
                }
            });
            t
        } else {
            if crate::tracing() {
                crate::trace(format_args!("call {slot} of {}: its apartment is gone", name(&p.iid)));
            }
            TOOK.with(|v| v.iter().find(|e| e.0 == p.iid && e.1 == slot).map(|e| e.2)).unwrap_or_else(|| arguments(form, slot))
        };
        give_back(this);
        (r.result, (took as usize / 4).saturating_sub(1))
    }
}

/// The bytes of arguments a method takes (the object's pointer too), as
/// its description says. (For the 32-bit convention.)
unsafe fn arguments(form: Form, slot: u32) -> u32 {
    unsafe {
        4 + match form {
            Form::Table(t) => t.get(slot as usize - 3).map_or(0, |m| 4 * m.len() as u32),
            Form::Ole(t) => t.methods.get(slot as usize - 3).map_or(0, |m| m.iter().map(|p| if matches!(p, P::Q) { 8 } else { 4 }).sum()),
            Form::Dispatch => [4, 12, 20, 32][(slot as usize - 3).min(3)],
            Form::Typed(d) if d.dispatch && slot < 7 => [4, 12, 20, 32][slot as usize - 3],
            Form::Typed(d) => d.slots.iter().find(|s| s.0 as u32 == slot).map_or(0, |s| s.1.params.iter().map(|p| 4 * kind_of(d.lib, &p.ty).words() as u32).sum()),
            Form::Ndr(v, base) if ptrat(v + PTR) != 0 && slot < u32at(v + 2 * PTR) => {
                let info = ptrat(v + PTR);
                match u16at(ptrat(info + 3 * PTR) + 2 * slot as usize) {
                    0xffff => base.map_or(0, |b| arguments(self::form(&b), slot) - 4),
                    at => {
                        let p = proc_at(ptrat(info + 2 * PTR) + at);
                        let ret = (0..p.count).any(|i| param(&p, i, 0, 0).0 & PF_RETURN != 0);
                        (p.stack as u32).saturating_sub(if ret { 8 } else { 4 })
                    }
                }
            }
            _ => 0,
        }
    }
}

/// QueryInterface of a proxy: asked of the object on its thread.
unsafe fn query_proxy(p: &Proxy, iid: usize, out: *mut usize) -> u32 {
    unsafe {
        if out.is_null() || iid == 0 {
            return E_POINTER;
        }
        *out = 0;
        let g = *(iid as *const Guid);
        let this = p as *const Proxy as *mut Proxy;
        if g == p.iid {
            take_one(this);
            *out = this as usize;
            return S_OK;
        }
        if let Some(q) = MANAGERS.with(|_| {
            let m = &mut *p.mgr;
            let q = m.proxies.iter().find(|&&q| (*q).iid == g).copied();
            m.refs += q.is_some() as u32;
            q
        }) {
            *out = q as usize;
            return S_OK;
        }
        if g == IID_IMARSHAL {
            *out = std_marshal(this as usize);
            return S_OK;
        }
        // IStdMarshalInfo, IExternalConnection: the object's are not for
        // its proxies' users.
        if g == Guid::ole(0x18) || g == Guid::ole(0x19) {
            return E_NOINTERFACE;
        }
        if g != IID_IUNKNOWN && g != crate::com::IID_ISUPPORTERRORINFO && matches!(form(&g), Form::Nothing) {
            if crate::tracing() {
                crate::trace(format_args!("query {:#x} for {}: refused", (*p.mgr).unk, name(&g)));
            }
            return E_NOINTERFACE;
        }
        let home = (*p.mgr).home;
        let mut r = request(__here_query as unsafe extern "C" fn() as usize, Form::Nothing, 0);
        let mut got = 0usize;
        (r.args[0], r.args[1], r.args[2], r.n) = ((*p.mgr).unk, &g as *const Guid as usize, &mut got as *mut usize as usize, 3);
        take_one(this);
        if home == context::here() {
            r.result = here_query(r.args[0], &g, &mut got);
        } else {
            send(home, &mut r);
        }
        give_back(this);
        let got = core::hint::black_box(got);
        if crate::tracing() {
            crate::trace(format_args!("{:x}>{:x} query {:#x} for {}: {:#x}", context::here() as usize, home as usize, (*p.mgr).unk, name(&g), r.result));
        }
        if r.result == S_OK {
            *out = got;
        }
        r.result
    }
}

/// On the object's thread: its interface, wrapped.
unsafe extern "stdcall" fn here_query(unk: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let mut p = 0usize;
        let r = call_method(unk, 0, &[iid as usize, &mut p as *mut usize as usize]);
        let p = core::hint::black_box(p);
        if r != S_OK || p == 0 {
            return if r == S_OK { E_NOINTERFACE } else { r };
        }
        *out = wrap(p, &*iid);
        release(p);
        S_OK
    }
}

thunk!(__here_query, here_query, 3);

// ---- A proxy's IMarshal ----

pub const IID_IMARSHAL: Guid = Guid::ole(3);

/// The standard marshaler, which every proxy has: programs tell one from
/// an object of their own by it.
#[repr(C)]
struct Marshal {
    vtbl: *const usize,
    refs: core::sync::atomic::AtomicU32,
    proxy: usize,
}

/// The IMarshal of a proxy (a reference to each).
pub unsafe fn std_marshal(proxy: usize) -> usize {
    unsafe { add_ref(proxy) };
    Box::into_raw(Box::new(Marshal { vtbl: MARSHAL.ptr(), refs: core::sync::atomic::AtomicU32::new(1), proxy })) as usize
}

unsafe extern "stdcall" fn sm_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        if *iid == IID_IMARSHAL {
            sm_add_ref(p);
            *out = p;
            return S_OK;
        }
        call_method((*(p as *const Marshal)).proxy, 0, &[iid as usize, out as usize])
    }
}

unsafe extern "stdcall" fn sm_add_ref(p: usize) -> u32 {
    unsafe { (*(p as *const Marshal)).refs.fetch_add(1, core::sync::atomic::Ordering::AcqRel) + 1 }
}

unsafe extern "stdcall" fn sm_release(p: usize) -> u32 {
    unsafe {
        let n = (*(p as *const Marshal)).refs.fetch_sub(1, core::sync::atomic::Ordering::AcqRel) - 1;
        if n == 0 {
            release(Box::from_raw(p as *mut Marshal).proxy);
        }
        n
    }
}

unsafe extern "stdcall" fn sm_class(_p: usize, _iid: usize, _pv: usize, _ctx: u32, _pvctx: usize, _flags: u32, out: *mut Guid) -> u32 {
    unsafe { *out = Guid::ole(0x17) };
    S_OK
}

unsafe extern "stdcall" fn sm_size(_p: usize, iid: *const Guid, pv: usize, ctx: u32, pvctx: usize, flags: u32, out: *mut u32) -> u32 {
    unsafe { crate::ole2::CoGetMarshalSizeMax(out, iid, pv, ctx, pvctx, flags) }
}

unsafe extern "stdcall" fn sm_write(p: usize, stm: usize, iid: *const Guid, pv: usize, ctx: u32, pvctx: usize, flags: u32) -> u32 {
    unsafe { crate::ole2::CoMarshalInterface(stm, iid, if pv != 0 { pv } else { (*(p as *const Marshal)).proxy }, ctx, pvctx, flags) }
}

unsafe extern "stdcall" fn sm_read(_p: usize, stm: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe { crate::ole2::CoUnmarshalInterface(stm, iid, out) }
}

unsafe extern "stdcall" fn sm_free(_p: usize, stm: usize) -> u32 {
    unsafe { crate::ole2::CoReleaseMarshalData(stm) }
}

unsafe extern "stdcall" fn sm_disconnect(_p: usize, _res: u32) -> u32 {
    S_OK
}

thunk!(__stdm_query, sm_query, 3);
thunk!(__stdm_add_ref, sm_add_ref, 1);
thunk!(__stdm_release, sm_release, 1);
thunk!(__stdm_class, sm_class, 7);
thunk!(__stdm_size, sm_size, 7);
thunk!(__stdm_write, sm_write, 7);
thunk!(__stdm_read, sm_read, 4);
thunk!(__stdm_free, sm_free, 2);
thunk!(__stdm_disconnect, sm_disconnect, 2);

static MARSHAL: crate::typeinfo::Vtbl<9> =
    crate::typeinfo::Vtbl([__stdm_query, __stdm_add_ref, __stdm_release, __stdm_class, __stdm_size, __stdm_write, __stdm_read, __stdm_free, __stdm_disconnect]);

// ---- The global interface table ----

/// Interfaces for any apartment to get: (cookie, what `wrap` made).
static GLOBALS: Global<(u32, Vec<(u32, usize)>)> = Global::new((0, Vec::new()));

const CLSID_STDGLOBALINTERFACETABLE: Guid = Guid::ole(0x323);
const IID_IGLOBALINTERFACETABLE: Guid = Guid::ole(0x146);

unsafe extern "stdcall" fn git_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let known = *iid == IID_IUNKNOWN || *iid == IID_IGLOBALINTERFACETABLE;
        *out = if known { p } else { 0 };
        if known { S_OK } else { E_NOINTERFACE }
    }
}

unsafe extern "stdcall" fn git_register(_p: usize, unk: usize, iid: *const Guid, cookie: *mut u32) -> u32 {
    unsafe {
        if unk == 0 || iid.is_null() || cookie.is_null() {
            return E_INVALIDARG;
        }
        let p = query(unk, &*iid);
        if p == 0 {
            return E_NOINTERFACE;
        }
        let q = wrap(p, &*iid);
        release(p);
        *cookie = GLOBALS.with(|g| {
            g.0 += 1;
            // (Windows' are not small numbers either.)
            let c = 0x100 * g.0 + 1;
            g.1.push((c, q));
            c
        });
        S_OK
    }
}

unsafe extern "stdcall" fn git_revoke(_p: usize, cookie: u32) -> u32 {
    match GLOBALS.with(|g| g.1.iter().position(|e| e.0 == cookie).map(|i| g.1.swap_remove(i).1)) {
        Some(q) => {
            unsafe { release(q) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "stdcall" fn git_get(_p: usize, cookie: u32, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_INVALIDARG;
        }
        *out = 0;
        let Some(q) = GLOBALS.with(|g| g.1.iter().find(|e| e.0 == cookie).map(|e| e.1)) else { return E_INVALIDARG };
        add_ref(q);
        let p = unwrap(q);
        let r = call_method(p, 0, &[iid as usize, out as usize]);
        release(p);
        r
    }
}

unsafe extern "stdcall" fn git_class_query(p: usize, iid: *const Guid, out: *mut usize) -> u32 {
    unsafe {
        let known = *iid == IID_IUNKNOWN || *iid == IID_ICLASSFACTORY;
        *out = if known { p } else { 0 };
        if known { S_OK } else { E_NOINTERFACE }
    }
}

unsafe extern "stdcall" fn git_create(_p: usize, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if outer != 0 {
        return 0x8004_0110; // CLASS_E_NOAGGREGATION
    }
    unsafe { git_query(&raw const GIT as usize, iid, out) }
}

unsafe extern "stdcall" fn git_lock(_p: usize, _lock: u32) -> u32 {
    S_OK
}

thunk!(__git_query, git_query, 3);
thunk!(__git_register, git_register, 4);
thunk!(__git_revoke, git_revoke, 2);
thunk!(__git_get, git_get, 4);
thunk!(__git_class_query, git_class_query, 3);
thunk!(__git_create, git_create, 4);
thunk!(__git_lock, git_lock, 2);

static GIT_VTBL: crate::typeinfo::Vtbl<6> = crate::typeinfo::Vtbl([__git_query, __ps_one, __ps_one, __git_register, __git_revoke, __git_get]);
static GIT_CLASS_VTBL: crate::typeinfo::Vtbl<5> = crate::typeinfo::Vtbl([__git_class_query, __ps_one, __ps_one, __git_create, __git_lock]);

#[repr(transparent)]
struct Single(*const unsafe extern "C" fn());
unsafe impl Sync for Single {}

static GIT: Single = Single(GIT_VTBL.0.as_ptr());
static GIT_CLASS: Single = Single(GIT_CLASS_VTBL.0.as_ptr());

/// The class object of the global interface table.
pub fn class(g: &Guid) -> Option<usize> {
    (*g == CLSID_STDGLOBALINTERFACETABLE).then_some(&raw const GIT_CLASS as usize)
}
