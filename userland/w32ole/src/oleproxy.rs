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
use crate::ole2::ReleaseStgMedium;
use crate::wire::{self, Rd, Res, W};
use crate::{call_method, E_FAIL, E_INVALIDARG, E_NOTIMPL, S_OK};

/// A parameter. Pointers may be NULL unless the method needs them.
#[derive(Clone, Copy)]
pub enum P {
    /// A DWORD; 8 bytes by value.
    D,
    Q,
    /// DWORDs the method writes: 1, 2 (a SIZEL, a ULARGE_INTEGER)...
    Out(usize),
    /// Bytes the method reads: a RECT, a MSG, a FILETIME.
    In(usize),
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
            &[D, In(28), If(CLIENTSITE), D, D, In(16)],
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

unsafe fn rd(p: u32, k: usize) -> u32 {
    unsafe { (p as *const u32).add(k).read_unaligned() }
}

unsafe fn raw<'a>(p: u32, n: usize) -> &'a [u8] {
    if p == 0 || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, n) } }
}

unsafe fn poke(p: u32, b: &[u8]) {
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()) };
    }
}

/// An interface pointer, NULL if it cannot be sent: whether it was.
unsafe fn put_if(w: &mut W, p: u32, iid: &Guid) -> bool {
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

unsafe fn put_format(w: &mut W, p: u32) {
    w.u8((p != 0) as u8);
    if p != 0 {
        for k in [0, 2, 3, 4] {
            w.u32(unsafe { rd(p, k) });
        }
    }
}

fn get_format(r: &mut Rd) -> Res<Option<[u32; 5]>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some([r.u32()? & 0xffff, 0, r.u32()?, r.u32()?, r.u32()?]))
}

const DV_E_TYMED: u32 = 0x8004_0069;

/// An STGMEDIUM (`cf`: what format it holds).
unsafe fn put_medium(w: &mut W, p: u32) -> Res<()> {
    let (tymed, h) = if p == 0 { (0, 0) } else { unsafe { (rd(p, 0), rd(p, 1)) } };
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

unsafe fn get_medium(r: &mut Rd) -> Res<[u32; 3]> {
    let tymed = r.u32()?;
    if r.u8()? == 0 {
        return Ok([tymed, 0, 0]);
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
    if h == 0 { Err(crate::E_OUTOFMEMORY) } else { Ok([tymed, h, 0]) }
}

/// A string for the caller to CoTaskMemFree.
fn task_wstr(s: &[u16]) -> u32 {
    let p = crate::com::CoTaskMemAlloc(2 * s.len() as u32 + 2) as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            p.add(s.len()).write(0);
        }
    }
    p as u32
}

const STAT: usize = 72;
const VERB: usize = 16;

/// A structure that begins with a name (STATSTG) or has one at `at`
/// (OLEVERB): the name, then its other bytes.
unsafe fn put_named(w: &mut W, p: u32, size: usize, at: usize) {
    let s = unsafe { rd(p, at) };
    w.wstr(if s == 0 { None } else { Some(unsafe { crate::wstr(s as *const u16) }) });
    w.bytes(unsafe { raw(p, size) });
}

unsafe fn get_named(r: &mut Rd, p: u32, at: usize) -> Res<()> {
    let s = r.wstr()?;
    let b = r.bytes()?;
    if p != 0 {
        unsafe {
            poke(p, b);
            ((p as *mut u32).add(at)).write_unaligned(s.map_or(0, |s| task_wstr(&s)));
        }
    }
    Ok(())
}

// ---- The proxy ----

/// A method's parameters: where each is on the stack, and how many
/// DWORDs there are.
fn layout(m: &[P]) -> (Vec<usize>, usize) {
    let mut n = 0;
    let at = m
        .iter()
        .map(|p| {
            let k = n;
            n += if matches!(p, Q) { 2 } else { 1 };
            k
        })
        .collect();
    (at, n)
}

/// A proxy's call through slot `slot`: the result and how many DWORDs of
/// arguments there were.
pub fn call(f: &Fixed, slot: u32, a: &dyn Fn(usize) -> u32, send: &dyn Fn(&[u8]) -> Res<Vec<u8>>) -> (u32, usize) {
    let Some(m) = f.methods.get(slot as usize - 3) else { return (crate::E_UNEXPECTED, 0) };
    let (at, n) = layout(m);
    let r = unsafe { call_(f, m, &|k| a(at[k]), &|k| a(at[k] + 1), send) };
    if crate::tracing() && !matches!(r, Ok(h) if h & 0x8000_0000 == 0) {
        crate::trace(format_args!("{:#x} slot {slot}: {:#x}", f.iid.d1, r.unwrap_or_else(|e| e)));
    }
    (r.unwrap_or_else(|e| e), n)
}

unsafe fn call_(f: &Fixed, m: &[P], a: &dyn Fn(usize) -> u32, hi: &dyn Fn(usize) -> u32, send: &dyn Fn(&[u8]) -> Res<Vec<u8>>) -> Res<u32> {
    let mut w = W::default();
    for (k, p) in m.iter().enumerate() {
        let v = a(k);
        unsafe {
            match *p {
                D => w.u32(v),
                Q => {
                    w.u32(v);
                    w.u32(hi(k));
                }
                In(n) => {
                    w.u8((v != 0) as u8);
                    w.0.extend_from_slice(raw(v, n * (v != 0) as usize));
                }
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
                InArr(n, size) => w.bytes(raw(v, a(n) as usize * size)),
                // What comes back starts empty.
                OutIf(_) | OutAny(_) | OutStr => {
                    if v == 0 {
                        return Err(E_INVALIDARG);
                    }
                    poke(v, &[0; 4]);
                }
                OutMedium => poke(v, &[0; 12]),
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
                    (v as *mut u32).write_unaligned(s.map_or(0, |s| task_wstr(&s)));
                }
                OutIf(_) | OutAny(_) => {
                    let p = wire::get_iface(&mut r)?;
                    (v as *mut u32).write_unaligned(p);
                }
                OutFormat => {
                    if let (Some(x), true) = (get_format(&mut r)?, v != 0) {
                        (v as *mut [u32; 5]).write_unaligned(x);
                    }
                }
                OutMedium => {
                    let x = get_medium(&mut r)?;
                    if v != 0 {
                        (v as *mut [u32; 3]).write_unaligned(x);
                    }
                }
                FillMedium => {
                    // A block filled in there comes back into the caller's.
                    let b = r.bytes()?;
                    if v != 0 && rd(v, 0) == 1 {
                        crate::dataobj::fill_block(rd(v, 1), b);
                    }
                }
                OutStat => {
                    get_named(&mut r, v, 0)?;
                }
                OutBytes(_) => {
                    let b = r.bytes()?;
                    poke(v, b);
                }
                OutFormats(_) => {
                    for j in 0..r.u32()? {
                        if let Some(x) = get_format(&mut r)? {
                            ((v + 20 * j) as *mut [u32; 5]).write_unaligned(x);
                        }
                    }
                }
                OutStats(_) => {
                    for j in 0..r.u32()? {
                        get_named(&mut r, v + STAT as u32 * j, 0)?;
                    }
                }
                OutVerbs(_) => {
                    for j in 0..r.u32()? {
                        get_named(&mut r, v + VERB as u32 * j, 1)?;
                    }
                }
                // SetData's medium is the object's now: ours goes.
                Medium if !f.void && a(k + 1) != 0 && v != 0 => ReleaseStgMedium(v as *mut u32),
                _ => {}
            }
        }
    }
    Ok(hr)
}

// ---- The stub ----

/// Room for a parameter the method reads or writes.
fn room(n: usize) -> Box<[u32]> {
    alloc::vec![0u32; n.div_ceil(4).max(1)].into_boxed_slice()
}

/// Call the object for a proxy: its reply.
pub unsafe fn serve(f: &Fixed, obj: u32, slot: u32, r: &mut Rd, w: &mut W) -> Res<()> {
    let Some(m) = (slot as usize).checked_sub(3).and_then(|k| f.methods.get(k)) else { return Err(E_NOTIMPL) };
    // Each parameter's value(s) and what it points to.
    let mut vals: Vec<[u32; 2]> = Vec::new();
    let mut keep: Vec<Box<[u32]>> = Vec::new();
    for p in m.iter() {
        let mut mem: Option<Vec<u8>> = None;
        let mut v = [0u32; 2];
        match *p {
            D => v[0] = r.u32()?,
            Q => v = [r.u32()?, r.u32()?],
            In(n) => {
                if r.u8()? != 0 {
                    mem = Some(r.take(n)?.to_vec());
                }
            }
            Str => mem = r.wstr()?.map(|s| s.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect()),
            P::Guid => {
                if r.u8()? != 0 {
                    mem = Some(r.take(16)?.to_vec());
                }
            }
            If(_) => v[0] = unsafe { wire::get_iface(r) }.unwrap_or(0),
            Format => mem = get_format(r)?.map(|x| x.iter().flat_map(|v| v.to_le_bytes()).collect()),
            Medium | FillMedium => mem = Some(unsafe { get_medium(r)? }.iter().flat_map(|v| v.to_le_bytes()).collect()),
            Palette | InArr(..) => {
                let b = r.bytes()?;
                mem = (!b.is_empty()).then(|| b.to_vec());
            }
            Out(n) => mem = Some(alloc::vec![0; 4 * n]),
            OutGuid => mem = Some(alloc::vec![0; 16]),
            OutStr | OutIf(_) | OutAny(_) => mem = Some(alloc::vec![0; 4]),
            OutFormat => mem = Some(alloc::vec![0; 20]),
            OutMedium => mem = Some(alloc::vec![0; 12]),
            OutStat => mem = Some(alloc::vec![0; STAT]),
            Null | OutBytes(_) | OutFormats(_) | OutStats(_) | OutVerbs(_) => {}
        }
        if let Some(b) = mem {
            let b2 = room(b.len());
            unsafe { poke(b2.as_ptr() as u32, &b) };
            v[0] = b2.as_ptr() as u32;
            keep.push(b2);
        }
        vals.push(v);
    }
    // The arrays the method fills: their counts are known now.
    for (k, p) in m.iter().enumerate() {
        let (n, size) = match *p {
            OutBytes(n) => (n, 1),
            OutFormats(n) => (n, 20),
            OutStats(n) => (n, STAT),
            OutVerbs(n) => (n, VERB),
            _ => continue,
        };
        // (A caller asks for more than there can be.)
        let count = (vals[n][0] as usize).min((64 << 20) / size);
        vals[n][0] = count as u32;
        let b = room(count * size);
        vals[k][0] = b.as_ptr() as u32;
        keep.push(b);
    }
    let mut args = Vec::new();
    for (p, v) in m.iter().zip(&vals) {
        args.push(v[0]);
        if matches!(p, Q) {
            args.push(v[1]);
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
            unsafe { rd(vals[done][0], 0) }.min(n)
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
                    let s = rd(v, 0);
                    out.wstr(if s == 0 { None } else { Some(crate::wstr(s as *const u16)) });
                    CoTaskMemFree(s as *mut u8);
                }
                OutIf(_) | OutAny(_) if ok => {
                    let g = match *p {
                        OutIf(g) => g,
                        OutAny(n) if vals[n][0] != 0 => (vals[n][0] as *const Guid).read_unaligned(),
                        _ => crate::com::IID_IUNKNOWN,
                    };
                    let i = rd(v, 0);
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
                    ReleaseStgMedium(v as *mut u32);
                }
                FillMedium => {
                    if ok {
                        out.bytes(&if rd(v, 0) == 1 { block_bytes(rd(v, 1)) } else { Vec::new() });
                    }
                    ReleaseStgMedium(v as *mut u32);
                }
                // The object keeps SetData's medium if told to.
                Medium if f.void || !ok || vals[k + 1][0] == 0 => ReleaseStgMedium(v as *mut u32),
                OutStat if ok => {
                    put_named(&mut out, v, STAT, 0);
                    CoTaskMemFree(rd(v, 0) as *mut u8);
                }
                OutBytes(_) if ok => out.bytes(raw(v, got() as usize)),
                OutFormats(_) if ok => {
                    out.u32(got());
                    for j in 0..got() {
                        put_format(&mut out, v + 20 * j);
                    }
                }
                OutStats(_) | OutVerbs(_) if ok => {
                    let (size, at) = if matches!(p, OutStats(_)) { (STAT, 0) } else { (VERB, 1) };
                    out.u32(got());
                    for j in 0..got() {
                        let q = v + size as u32 * j;
                        put_named(&mut out, q, size, at);
                        CoTaskMemFree(rd(q, at) as *mut u8);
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
