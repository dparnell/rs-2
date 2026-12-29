//! OLE's own interfaces between processes (OLE32's built-in proxies and
//! stubs): IOleObject, IDataObject, IPersistStorage, IStorage, IStream,
//! the sites and sinks, enumerators. No type library describes them; each
//! is a table here, a method a list of parameters, read the same way by
//! the proxy (`call`) and the stub (`serve`).
//!
//! Monikers (OLE's own) go by value, a bind context as a new one. Interface
//! pointers no table describes (in-place activation's windows) go as NULL; an [out] one makes the call fail. A FORMATETC
//! loses its target device.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{CoTaskMemFree, Guid};
use crate::dataobj::{block_bytes, new_block};
use crate::handler::{picture_bits, picture_handle};
use crate::ole2::{self, ReleaseStgMedium};
use crate::wire::{self, Rd, Res, W};
use crate::{at, call_method, handle, PTR, E_FAIL, E_INVALIDARG, E_NOTIMPL, S_OK};

/// A parameter. Pointers may be NULL unless the method needs them.
#[derive(Clone, Copy)]
pub enum P {
    /// A DWORD; 8 bytes by value.
    D,
    Q,
    /// DWORDs the method writes: 1, 2 (a SIZEL, a ULARGE_INTEGER)...
    Out(usize),
    /// Bytes the method reads: a RECT, a FILETIME.
    In(usize),
    Msg,
    Str,
    OutStr,
    Guid,
    OutGuid,
    If(Guid),
    OutIf(Guid),
    /// An interface pointer of the IID parameter `.0` says.
    OutAny(usize),
    Format,
    OutFormat,
    /// STGMEDIUMs: read; made by the method; filled in by it. (For SetData,
    /// the next parameter says whether the object keeps it.)
    Medium,
    OutMedium,
    FillMedium,
    OutStat,
    Palette,
    /// Always NULL (reserved, SNBs).
    Null,
    /// An array of `.1`-byte elements the method reads, as many as
    /// parameter `.0` says.
    InArr(usize, usize),
    /// What the method writes as many as parameter `.0` asks for; the
    /// parameter after that says how many came. Bytes, FORMATETCs,
    /// STATSTGs, OLEVERBs.
    OutBytes(usize),
    OutFormats(usize),
    OutStats(usize),
    OutVerbs(usize),
}

use P::*;

pub struct Fixed {
    pub iid: Guid,
    /// The methods from slot 3 on.
    pub methods: &'static [&'static [P]],
    /// The methods return nothing.
    pub void: bool,
}

const PERSIST: Guid = Guid::ole(0x10c);
const PERSISTSTORAGE: Guid = Guid::ole(0x10a);
const PERSISTFILE: Guid = Guid::ole(0x10b);
const PERSISTSTREAM: Guid = Guid::ole(0x109);
const LOCKBYTES: Guid = Guid::ole(0x0a);
const STORAGE: Guid = Guid::ole(0x0b);
const STREAM: Guid = Guid::ole(0x0c);
const ENUMSTATSTG: Guid = Guid::ole(0x0d);
const MONIKER: Guid = Guid::ole(0x0f);
const SEQSTREAM: Guid = Guid { d1: 0x0c73_3a30, d2: 0x2a1c, d3: 0x11ce, d4: [0xad, 0xe5, 0, 0xaa, 0, 0x44, 0x77, 0x3d] };
const ENUMFORMATETC: Guid = Guid::ole(0x103);
const ENUMVERB: Guid = Guid::ole(0x104);
const ENUMSTATDATA: Guid = Guid::ole(0x105);
const DATAOBJECT: Guid = Guid::ole(0x10e);
const ADVISESINK: Guid = Guid::ole(0x10f);
const OLEOBJECT: Guid = Guid::ole(0x112);
const CLIENTSITE: Guid = Guid::ole(0x118);
const CONTAINER: Guid = Guid::ole(0x11b);
const BINDCTX: Guid = Guid::ole(0x0e);
const ENUMUNKNOWN: Guid = Guid::ole(0x100);

static TABLE: [Fixed; 19] = [
    Fixed { iid: PERSIST, void: false, methods: &[&[OutGuid]] },
    Fixed {
        iid: PERSISTSTORAGE,
        void: false,
        methods: &[&[OutGuid], &[], &[If(STORAGE)], &[If(STORAGE)], &[If(STORAGE), D], &[If(STORAGE)], &[]],
    },
    Fixed { iid: PERSISTFILE, void: false, methods: &[&[OutGuid], &[], &[Str, D], &[Str, D], &[Str], &[OutStr]] },
    Fixed { iid: PERSISTSTREAM, void: false, methods: &[&[OutGuid], &[], &[If(STREAM)], &[If(STREAM), D], &[Out(2)]] },
    Fixed {
        iid: LOCKBYTES,
        void: false,
        methods: &[&[Q, OutBytes(2), D, Out(1)], &[Q, InArr(2, 1), D, Out(1)], &[], &[Q], &[Q, Q, D], &[Q, Q, D], &[OutStat, D]],
    },
    Fixed {
        iid: STORAGE,
        void: false,
        methods: &[
            &[Str, D, D, D, OutIf(STREAM)],
            &[Str, Null, D, D, OutIf(STREAM)],
            &[Str, D, D, D, OutIf(STORAGE)],
            &[Str, If(STORAGE), D, Null, D, OutIf(STORAGE)],
            &[D, InArr(0, 16), Null, If(STORAGE)],
            &[Str, If(STORAGE), Str, D],
            &[D],
            &[],
            &[D, Null, D, OutIf(ENUMSTATSTG)],
            &[Str],
            &[Str, Str],
            &[Str, In(8), In(8), In(8)],
            &[P::Guid],
            &[D, D],
            &[OutStat, D],
        ],
    },
    Fixed {
        iid: STREAM,
        void: false,
        methods: &[
            &[OutBytes(1), D, Out(1)],
            &[InArr(1, 1), D, Out(1)],
            &[Q, D, Out(2)],
            &[Q],
            &[If(STREAM), Q, Out(2), Out(2)],
            &[D],
            &[],
            &[Q, Q, D],
            &[Q, Q, D],
            &[OutStat, D],
            &[OutIf(STREAM)],
        ],
    },
    Fixed { iid: SEQSTREAM, void: false, methods: &[&[OutBytes(1), D, Out(1)], &[InArr(1, 1), D, Out(1)]] },
    Fixed { iid: ENUMSTATSTG, void: false, methods: &[&[D, OutStats(0), Out(1)], &[D], &[], &[OutIf(ENUMSTATSTG)]] },
    Fixed { iid: ENUMFORMATETC, void: false, methods: &[&[D, OutFormats(0), Out(1)], &[D], &[], &[OutIf(ENUMFORMATETC)]] },
    Fixed { iid: ENUMVERB, void: false, methods: &[&[D, OutVerbs(0), Out(1)], &[D], &[], &[OutIf(ENUMVERB)]] },
    Fixed {
        iid: DATAOBJECT,
        void: false,
        methods: &[
            &[Format, OutMedium],
            &[Format, FillMedium],
            &[Format],
            &[Format, OutFormat],
            &[Format, Medium, D],
            &[D, OutIf(ENUMFORMATETC)],
            &[Format, D, If(ADVISESINK), Out(1)],
            &[D],
            &[OutIf(ENUMSTATDATA)],
        ],
    },
    Fixed { iid: ADVISESINK, void: true, methods: &[&[Format, Medium], &[D, D], &[If(MONIKER)], &[], &[]] },
    Fixed {
        iid: OLEOBJECT,
        void: false,
        methods: &[
            &[If(CLIENTSITE)],
            &[OutIf(CLIENTSITE)],
            &[Str, Str],
            &[D],
            &[D, If(MONIKER)],
            &[D, D, OutIf(MONIKER)],
            &[If(DATAOBJECT), D, D],
            &[D, OutIf(DATAOBJECT)],
            &[D, Msg, If(CLIENTSITE), D, D, In(16)],
            &[OutIf(ENUMVERB)],
            &[],
            &[],
            &[OutGuid],
            &[D, OutStr],
            &[D, In(8)],
            &[D, Out(2)],
            &[If(ADVISESINK), Out(1)],
            &[D],
            &[OutIf(ENUMSTATDATA)],
            &[D, Out(1)],
            &[Palette],
        ],
    },
    Fixed { iid: CLIENTSITE, void: false, methods: &[&[], &[D, D, OutIf(MONIKER)], &[OutIf(CONTAINER)], &[], &[D], &[]] },
    Fixed { iid: CONTAINER, void: false, methods: &[&[If(BINDCTX), Str, Out(1), OutIf(MONIKER)], &[D, OutIf(ENUMUNKNOWN)], &[D]] },
    // IParseDisplayName.
    Fixed { iid: Guid::ole(0x11a), void: false, methods: &[&[If(BINDCTX), Str, Out(1), OutIf(MONIKER)]] },
    // IOleItemContainer.
    Fixed {
        iid: Guid::ole(0x11c),
        void: false,
        methods: &[
            &[If(BINDCTX), Str, Out(1), OutIf(MONIKER)],
            &[D, OutIf(ENUMUNKNOWN)],
            &[D],
            &[Str, D, If(BINDCTX), P::Guid, OutAny(3)],
            &[Str, If(BINDCTX), P::Guid, OutAny(2)],
            &[Str],
        ],
    },
    Fixed { iid: Guid::ole(0x126), void: false, methods: &[&[OutGuid], &[If(BINDCTX)], &[], &[D, D], &[D]] },
];

pub fn find(iid: &Guid) -> Option<&'static Fixed> {
    TABLE.iter().find(|f| f.iid == *iid)
}

// ---- Values ----

unsafe fn rd(p: usize, k: usize) -> u32 {
    unsafe { (p as *const u32).add(k).read_unaligned() }
}

/// A pointer or handle there.
unsafe fn rp(p: usize) -> usize {
    unsafe { (p as *const usize).read_unaligned() }
}

unsafe fn raw<'a>(p: usize, n: usize) -> &'a [u8] {
    if p == 0 || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, n) } }
}

unsafe fn poke(p: usize, b: &[u8]) {
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()) };
    }
}

/// An interface pointer, NULL if it cannot be sent: whether it was.
unsafe fn put_if(w: &mut W, p: usize, iid: &Guid) -> bool {
    let at = w.0.len();
    if p != 0 && *iid == MONIKER {
        if let Some(b) = crate::moniker::to_bytes(p) {
            w.u8(3);
            w.bytes(&b);
            return true;
        }
    }
    if p != 0 && *iid == BINDCTX {
        w.u8(4);
        return true;
    }
    if p != 0 && crate::proxy::describe(iid).is_some() && unsafe { wire::put_iface(w, p, iid) }.is_ok() {
        return true;
    }
    w.0.truncate(at);
    w.u8(0);
    p == 0
}

unsafe fn put_format(w: &mut W, p: usize) {
    w.u8((p != 0) as u8);
    if p != 0 {
        let f = unsafe { *(p as *const ole2::Format) };
        for v in [f.cf, f.aspect, f.lindex, f.tymed] {
            w.u32(v);
        }
    }
}

fn get_format(r: &mut Rd) -> Res<Option<ole2::Format>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(ole2::Format { cf: r.u32()? & 0xffff, ptd: 0, aspect: r.u32()?, lindex: r.u32()?, tymed: r.u32()? }))
}

const DV_E_TYMED: u32 = 0x8004_0069;

/// An STGMEDIUM (`cf`: what format it holds).
unsafe fn put_medium(w: &mut W, p: usize) -> Res<()> {
    let ole2::Medium { tymed, h, .. } = if p == 0 { ole2::Medium::NONE } else { unsafe { *(p as *const ole2::Medium) } };
    if h == 0 {
        w.u32(tymed);
        w.u8(0);
        return Ok(());
    }
    let at = w.0.len();
    w.u32(tymed);
    w.u8(1);
    match tymed {
        1 => w.bytes(&block_bytes(h)),
        2 => w.wstr(Some(unsafe { crate::wstr(h as *const u16) })),
        4 | 8 => {
            if !unsafe { put_if(w, h, if tymed == 4 { &STREAM } else { &STORAGE }) } {
                return Err(DV_E_TYMED);
            }
        }
        32 | 64 => {
            let Some((head, bits)) = picture_bits(tymed, h) else { return Err(DV_E_TYMED) };
            for v in head {
                w.u32(v);
            }
            w.bytes(&bits);
        }
        _ => {
            w.0.truncate(at);
            return Err(DV_E_TYMED);
        }
    }
    Ok(())
}

unsafe fn get_medium(r: &mut Rd) -> Res<ole2::Medium> {
    let tymed = r.u32()?;
    if r.u8()? == 0 {
        return Ok(ole2::Medium { tymed, ..ole2::Medium::NONE });
    }
    let h = match tymed {
        1 => new_block(r.bytes()?, 0x2002),
        2 => task_wstr(&r.wstr()?.unwrap_or_default()),
        4 | 8 => unsafe { wire::get_iface(r)? },
        _ => {
            let head = [r.u32()?, r.u32()?, r.u32()?];
            picture_handle(tymed, head, r.bytes()?)
        }
    };
    if h == 0 { Err(crate::E_OUTOFMEMORY) } else { Ok(ole2::Medium { tymed, h, unk: 0 }) }
}

/// A string for the caller to CoTaskMemFree.
fn task_wstr(s: &[u16]) -> usize {
    let p = crate::com::CoTaskMemAlloc(2 * s.len() + 2) as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            p.add(s.len()).write(0);
        }
    }
    p as usize
}

/// A structure with a name (CoTaskMemAlloc'd): its size, where the name
/// is, and its other parts, which go as they are in either width.
struct Named {
    size: usize,
    name: usize,
    parts: [(usize, usize); 2],
}

/// STATSTG: the name, the type, the rest from cbSize.
const STAT: Named = Named { size: at(72, 80), name: 0, parts: [(PTR, 4), (2 * PTR, 64)] };
/// OLEVERB: the verb, the name, flags and attributes.
const VERB: Named = Named { size: at(16, 24), name: PTR, parts: [(0, 4), (2 * PTR, 8)] };

unsafe fn put_named(w: &mut W, p: usize, n: &Named) {
    let s = unsafe { rp(p + n.name) };
    w.wstr(if s == 0 { None } else { Some(unsafe { crate::wstr(s as *const u16) }) });
    for (o, len) in n.parts {
        w.0.extend_from_slice(unsafe { raw(p + o, len) });
    }
}

unsafe fn get_named(r: &mut Rd, p: usize, n: &Named) -> Res<()> {
    let s = r.wstr()?;
    for (o, len) in n.parts {
        let b = r.take(len)?;
        if p != 0 {
            unsafe { poke(p + o, b) };
        }
    }
    if p != 0 {
        unsafe { ((p + n.name) as *mut usize).write_unaligned(s.map_or(0, |s| task_wstr(&s))) };
    }
    Ok(())
}

/// A MSG's numbers: the first four, handles and parameters, are a
/// pointer's size each but the second; time and point follow.
unsafe fn put_msg(w: &mut W, p: usize) {
    w.u8((p != 0) as u8);
    if p != 0 {
        for k in [0, PTR, 2 * PTR, 3 * PTR, 4 * PTR, 4 * PTR + 4, 4 * PTR + 8] {
            w.u32(unsafe { rd(p + k, 0) });
        }
    }
}

fn get_msg(r: &mut Rd) -> Res<Option<Vec<u8>>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    let mut b = Vec::new();
    for _ in 0..4 {
        b.extend_from_slice(&handle(r.u32()?).to_le_bytes());
    }
    b.extend_from_slice(r.take(12)?);
    b.resize(at(28, 48), 0);
    Ok(Some(b))
}

/// A structure's bytes.
fn bytes_of<T>(t: &T) -> Vec<u8> {
    unsafe { core::slice::from_raw_parts(t as *const T as *const u8, size_of::<T>()) }.to_vec()
}

const FORMAT: usize = size_of::<ole2::Format>();
const MEDIUM: usize = size_of::<ole2::Medium>();

// ---- The proxy ----

/// A method's parameters: where each is on the stack, and how many
/// words there are.
fn layout(m: &[P]) -> (Vec<usize>, usize) {
    let mut n = 0;
    let at = m
        .iter()
        .map(|p| {
            let k = n;
            n += if matches!(p, Q) { 8 / PTR } else { 1 };
            k
        })
        .collect();
    (at, n)
}

/// A proxy's call through slot `slot`: the result and how many words of
/// arguments there were.
pub fn call(f: &Fixed, slot: u32, a: &dyn Fn(usize) -> usize, send: &dyn Fn(&[u8]) -> Res<Vec<u8>>) -> (u32, usize) {
    let Some(m) = f.methods.get(slot as usize - 3) else { return (crate::E_UNEXPECTED, 0) };
    let (at, n) = layout(m);
    let r = unsafe { call_(f, m, &|k| a(at[k]), &|k| if PTR == 8 { (a(at[k]) as u64 >> 32) as u32 } else { a(at[k] + 1) as u32 }, send) };
    if crate::tracing() && !matches!(r, Ok(h) if h & 0x8000_0000 == 0) {
        crate::trace(format_args!("{:#x} slot {slot}: {:#x}", f.iid.d1, r.unwrap_or_else(|e| e)));
    }
    (r.unwrap_or_else(|e| e), n)
}

unsafe fn call_(f: &Fixed, m: &[P], a: &dyn Fn(usize) -> usize, hi: &dyn Fn(usize) -> u32, send: &dyn Fn(&[u8]) -> Res<Vec<u8>>) -> Res<u32> {
    let mut w = W::default();
    for (k, p) in m.iter().enumerate() {
        let v = a(k);
        unsafe {
            match *p {
                D => w.u32(v as u32),
                Q => {
                    w.u32(v as u32);
                    w.u32(hi(k));
                }
                In(n) => {
                    w.u8((v != 0) as u8);
                    w.0.extend_from_slice(raw(v, n * (v != 0) as usize));
                }
                Msg => put_msg(&mut w, v),
                Str => w.wstr(if v == 0 { None } else { Some(crate::wstr(v as *const u16)) }),
                P::Guid => {
                    w.u8((v != 0) as u8);
                    if v != 0 {
                        w.guid(&(v as *const Guid).read_unaligned());
                    }
                }
                If(g) => {
                    if !put_if(&mut w, v, &g) && crate::tracing() {
                        crate::trace(format_args!("{:#x} parameter {k}: sent as NULL", f.iid.d1));
                    }
                }
                Format => put_format(&mut w, v),
                Medium | FillMedium => put_medium(&mut w, v)?,
                Palette => w.bytes(raw(v, if v == 0 { 0 } else { 4 + 4 * (rd(v, 0) >> 16) as usize })),
                InArr(n, size) => w.bytes(raw(v, a(n) as u32 as usize * size)),
                // What comes back starts empty.
                OutIf(_) | OutAny(_) | OutStr => {
                    if v == 0 {
                        return Err(E_INVALIDARG);
                    }
                    poke(v, &[0; PTR]);
                }
                OutMedium => poke(v, &[0; MEDIUM]),
                Out(_) | OutGuid | OutFormat | OutStat | Null | OutBytes(_) | OutFormats(_) | OutStats(_) | OutVerbs(_) => {}
            }
        }
    }
    let reply = send(&w.0)?;
    let mut r = Rd::new(&reply);
    let hr = r.u32()?;
    if f.void || hr & 0x8000_0000 != 0 {
        return Ok(hr);
    }
    for (k, p) in m.iter().enumerate() {
        let v = a(k);
        unsafe {
            match *p {
                Out(n) => {
                    for j in 0..n {
                        let x = r.u32()?;
                        if v != 0 {
                            (v as *mut u32).add(j).write_unaligned(x);
                        }
                    }
                }
                OutGuid => {
                    let g = r.guid()?;
                    if v != 0 {
                        (v as *mut Guid).write_unaligned(g);
                    }
                }
                OutStr => {
                    let s = r.wstr()?;
                    (v as *mut usize).write_unaligned(s.map_or(0, |s| task_wstr(&s)));
                }
                OutIf(_) | OutAny(_) => {
                    let p = wire::get_iface(&mut r)?;
                    (v as *mut usize).write_unaligned(p);
                }
                OutFormat => {
                    if let (Some(x), true) = (get_format(&mut r)?, v != 0) {
                        (v as *mut ole2::Format).write_unaligned(x);
                    }
                }
                OutMedium => {
                    let x = get_medium(&mut r)?;
                    if v != 0 {
                        (v as *mut ole2::Medium).write_unaligned(x);
                    }
                }
                FillMedium => {
                    // A block filled in there comes back into the caller's.
                    let b = r.bytes()?;
                    if v != 0 && rd(v, 0) == 1 {
                        crate::dataobj::fill_block((*(v as *const ole2::Medium)).h, b);
                    }
                }
                OutStat => {
                    get_named(&mut r, v, &STAT)?;
                }
                OutBytes(_) => {
                    let b = r.bytes()?;
                    poke(v, b);
                }
                OutFormats(_) => {
                    for j in 0..r.u32()? {
                        if let Some(x) = get_format(&mut r)? {
                            ((v + FORMAT * j as usize) as *mut ole2::Format).write_unaligned(x);
                        }
                    }
                }
                OutStats(_) => {
                    for j in 0..r.u32()? {
                        get_named(&mut r, v + STAT.size * j as usize, &STAT)?;
                    }
                }
                OutVerbs(_) => {
                    for j in 0..r.u32()? {
                        get_named(&mut r, v + VERB.size * j as usize, &VERB)?;
                    }
                }
                // SetData's medium is the object's now: ours goes.
                Medium if !f.void && a(k + 1) != 0 && v != 0 => ReleaseStgMedium(v as *mut ole2::Medium),
                _ => {}
            }
        }
    }
    Ok(hr)
}

// ---- The stub ----

/// Room for a parameter the method reads or writes.
fn room(n: usize) -> Box<[u64]> {
    alloc::vec![0u64; n.div_ceil(8).max(1)].into_boxed_slice()
}

/// Call the object for a proxy: its reply.
pub unsafe fn serve(f: &Fixed, obj: usize, slot: u32, r: &mut Rd, w: &mut W) -> Res<()> {
    let Some(m) = (slot as usize).checked_sub(3).and_then(|k| f.methods.get(k)) else { return Err(E_NOTIMPL) };
    // Each parameter's value(s) and what it points to.
    let mut vals: Vec<[usize; 2]> = Vec::new();
    let mut keep: Vec<Box<[u64]>> = Vec::new();
    for p in m.iter() {
        let mut mem: Option<Vec<u8>> = None;
        let mut v = [0usize; 2];
        match *p {
            D => v[0] = r.u32()? as usize,
            Q => v = [r.u32()? as usize, r.u32()? as usize],
            In(n) => {
                if r.u8()? != 0 {
                    mem = Some(r.take(n)?.to_vec());
                }
            }
            Msg => mem = get_msg(r)?,
            Str => mem = r.wstr()?.map(|s| s.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect()),
            P::Guid => {
                if r.u8()? != 0 {
                    mem = Some(r.take(16)?.to_vec());
                }
            }
            If(_) => v[0] = unsafe { wire::get_iface(r) }.unwrap_or(0),
            Format => mem = get_format(r)?.map(|x| bytes_of(&x)),
            Medium | FillMedium => mem = Some(bytes_of(&unsafe { get_medium(r)? })),
            Palette | InArr(..) => {
                let b = r.bytes()?;
                mem = (!b.is_empty()).then(|| b.to_vec());
            }
            Out(n) => mem = Some(alloc::vec![0; 4 * n]),
            OutGuid => mem = Some(alloc::vec![0; 16]),
            OutStr | OutIf(_) | OutAny(_) => mem = Some(alloc::vec![0; PTR]),
            OutFormat => mem = Some(alloc::vec![0; FORMAT]),
            OutMedium => mem = Some(alloc::vec![0; MEDIUM]),
            OutStat => mem = Some(alloc::vec![0; STAT.size]),
            Null | OutBytes(_) | OutFormats(_) | OutStats(_) | OutVerbs(_) => {}
        }
        if let Some(b) = mem {
            let b2 = room(b.len());
            unsafe { poke(b2.as_ptr() as usize, &b) };
            v[0] = b2.as_ptr() as usize;
            keep.push(b2);
        }
        vals.push(v);
    }
    // The arrays the method fills: their counts are known now.
    for (k, p) in m.iter().enumerate() {
        let (n, size) = match *p {
            OutBytes(n) => (n, 1),
            OutFormats(n) => (n, FORMAT),
            OutStats(n) => (n, STAT.size),
            OutVerbs(n) => (n, VERB.size),
            _ => continue,
        };
        // (A caller asks for more than there can be.)
        let count = vals[n][0].min((64 << 20) / size);
        vals[n][0] = count;
        let b = room(count * size);
        vals[k][0] = b.as_ptr() as usize;
        keep.push(b);
    }
    let mut args = Vec::new();
    for (p, v) in m.iter().zip(&vals) {
        if matches!(p, Q) {
            crate::invoke::push_u64(&mut args, v[0] as u64 | (v[1] as u64) << 32);
        } else {
            args.push(v[0]);
        }
    }
    let mut hr = unsafe { call_method(obj, slot as usize, &args) };
    if f.void {
        hr = S_OK;
    }
    let ok = hr & 0x8000_0000 == 0;
    let mut out = W::default();
    for (k, p) in m.iter().enumerate() {
        let v = vals[k][0];
        // How many elements an array got: the next DWORD the method wrote.
        let got = || {
            let (n, done) = match *p {
                OutBytes(n) => (vals[n][0], n + 1),
                OutFormats(n) | OutStats(n) | OutVerbs(n) => (vals[n][0], k + 1),
                _ => return 0,
            };
            unsafe { rd(vals[done][0], 0) }.min(n as u32) as usize
        };
        unsafe {
            match *p {
                Out(n) if ok => {
                    for j in 0..n {
                        out.u32(rd(v, j));
                    }
                }
                OutGuid if ok => out.guid(&(v as *const Guid).read_unaligned()),
                OutStr if ok => {
                    let s = rp(v);
                    out.wstr(if s == 0 { None } else { Some(crate::wstr(s as *const u16)) });
                    CoTaskMemFree(s as *mut u8);
                }
                OutIf(_) | OutAny(_) if ok => {
                    let g = match *p {
                        OutIf(g) => g,
                        OutAny(n) if vals[n][0] != 0 => (vals[n][0] as *const Guid).read_unaligned(),
                        _ => crate::com::IID_IUNKNOWN,
                    };
                    let i = rp(v);
                    if !put_if(&mut out, i, &g) {
                        hr = E_FAIL;
                    }
                    if i != 0 {
                        crate::release(i);
                    }
                }
                OutFormat if ok => put_format(&mut out, v),
                OutMedium if ok => {
                    if let Err(e) = put_medium(&mut out, v) {
                        hr = e;
                    }
                    ReleaseStgMedium(v as *mut ole2::Medium);
                }
                FillMedium => {
                    if ok {
                        out.bytes(&if rd(v, 0) == 1 { block_bytes((*(v as *const ole2::Medium)).h) } else { Vec::new() });
                    }
                    ReleaseStgMedium(v as *mut ole2::Medium);
                }
                // The object keeps SetData's medium if told to.
                Medium if f.void || !ok || vals[k + 1][0] == 0 => ReleaseStgMedium(v as *mut ole2::Medium),
                OutStat if ok => {
                    put_named(&mut out, v, &STAT);
                    CoTaskMemFree(rp(v) as *mut u8);
                }
                OutBytes(_) if ok => out.bytes(raw(v, got())),
                OutFormats(_) if ok => {
                    out.u32(got() as u32);
                    for j in 0..got() {
                        put_format(&mut out, v + FORMAT * j);
                    }
                }
                OutStats(_) | OutVerbs(_) if ok => {
                    let n = if matches!(p, OutStats(_)) { &STAT } else { &VERB };
                    out.u32(got() as u32);
                    for j in 0..got() {
                        let q = v + n.size * j;
                        put_named(&mut out, q, n);
                        CoTaskMemFree(rp(q + n.name) as *mut u8);
                    }
                }
                If(_) if v != 0 => crate::release(v),
                _ => {}
            }
        }
    }
    drop(keep);
    w.u32(hr);
    if hr & 0x8000_0000 == 0 {
        w.0.extend_from_slice(&out.0);
    }
    Ok(())
}
