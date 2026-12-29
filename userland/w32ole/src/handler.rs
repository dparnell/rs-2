//! OLE's default handler: the object a container gets for an embedded (or
//! static) object whose program isn't running or isn't there. It keeps
//! the object's storage and draws the pictures in it (the cache: streams
//! "\2OlePres000"...). And OLE 1's object streams to storages and back,
//! as Access keeps its OLE Object fields.
//!
//! A verb, or IRunnableObject::Run, starts the class's local server
//! (`Handler::start`): the server loads the object from the same storage,
//! the calls go on to it (oleproxy.rs carries them), and what it says of
//! its data (IAdviseSink, `Sink`) renews the pictures. When it closes the
//! object, or the container lets go, the pictures remain.
//!
//! A linked object is one too, whose `link` (link.rs) says where its
//! source is: it runs by binding to that, and never saves or closes it.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IUNKNOWN};
use crate::dataobj::{block_bytes, memory_storage, new_block, new_enum, stream_bytes, Format, HMF};
use crate::link::{self, Link, CLSID_STDOLELINK, IID_IOLELINK, OLEUPDATE_ALWAYS, OLEUPDATE_ONCALL};
use crate::ole2::{Medium, ReleaseStgMedium};
use crate::typeinfo::Vtbl;
use crate::{call_method, handle, thunk, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

pub const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_ENHMETAFILE: u32 = 14;

const CF_PALETTE: u32 = 9;

const TYMED_HGLOBAL: u32 = 1;
const TYMED_GDI: u32 = 16;
const TYMED_MFPICT: u32 = 32;
const TYMED_ENHMF: u32 = 64;

const DVASPECT_CONTENT: u32 = 1;
const GMEM_MOVEABLE_SHARE: u32 = 0x2002;

const OLE_E_BLANK: u32 = 0x8004_0007;
const OLE_E_NOCONNECTION: u32 = 0x8004_0004;
const OLE_E_ADVISENOTSUPPORTED: u32 = 0x8004_0003;
const DV_E_FORMATETC: u32 = 0x8004_0064;
const DV_E_CLIPFORMAT: u32 = 0x8004_006a;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CONVERT10_E_OLESTREAM_GET: u32 = 0x8004_01c0;
const CONVERT10_E_OLESTREAM_PUT: u32 = 0x8004_01c1;
const CONVERT10_E_OLESTREAM_FMT: u32 = 0x8004_01c2;
const CONVERT10_E_STG_FMT: u32 = 0x8004_01c4;

const STGM_CREATE_EXCL: u32 = 0x1012;
const STGM_READ_EXCL: u32 = 0x10;

const IID_IPERSIST: Guid = Guid::ole(0x0000_010c);
const IID_IPERSISTSTORAGE: Guid = Guid::ole(0x0000_010a);
const IID_IOLEOBJECT: Guid = Guid::ole(0x0000_0112);
const IID_IVIEWOBJECT: Guid = Guid::ole(0x0000_010d);
const IID_IVIEWOBJECT2: Guid = Guid::ole(0x0000_0127);
const IID_IDATAOBJECT: Guid = Guid::ole(0x0000_010e);
const IID_IOLECACHE: Guid = Guid::ole(0x0000_011e);
const IID_IOLECACHE2: Guid = Guid::ole(0x0000_0128);
const IID_IRUNNABLEOBJECT: Guid = Guid::ole(0x0000_0126);
const IID_IADVISESINK: Guid = Guid::ole(0x0000_010f);

const CLSCTX_LOCAL_SERVER: u32 = 4;
const OLE_E_NOTRUNNING: u32 = 0x8004_0005;
const ADVF_NODATA: u32 = 1;
const ADVF_PRIMEFIRST: u32 = 2;
const ADVF_DATAONSTOP: u32 = 64;

/// The classes of static pictures, and OLE 1's Paintbrush and Package.
const CLSID_STATIC_METAFILE: Guid = Guid::ole(0x0000_0315);
const CLSID_STATIC_DIB: Guid = Guid::ole(0x0000_0316);
const CLSID_PBRUSH: Guid = Guid::ole(0x0003_000a);
pub const CLSID_PACKAGE: Guid = Guid::ole(0x0003_000c);
/// What OLE gives an OLE 1 class it doesn't know (it hashes the name).
const CLSID_OLE1: Guid = Guid::ole(0x0004_0000);

unsafe extern "stdcall" {
    #[link_name = "W32USER.SetMetaFileBitsEx"]
    fn SetMetaFileBitsEx(n: u32, p: *const u8) -> u32;
    #[link_name = "W32USER.GetMetaFileBitsEx"]
    fn GetMetaFileBitsEx(h: u32, n: u32, p: *mut u8) -> u32;
    #[link_name = "W32USER.PlayMetaFile"]
    fn PlayMetaFile(dc: u32, h: u32) -> i32;
    #[link_name = "W32USER.DeleteMetaFile"]
    fn DeleteMetaFile(h: u32) -> i32;
    #[link_name = "W32USER.SetEnhMetaFileBits"]
    fn SetEnhMetaFileBits(n: u32, p: *const u8) -> u32;
    #[link_name = "W32USER.GetEnhMetaFileBits"]
    fn GetEnhMetaFileBits(h: u32, n: u32, p: *mut u8) -> u32;
    #[link_name = "W32USER.PlayEnhMetaFile"]
    fn PlayEnhMetaFile(dc: u32, h: u32, r: *const i32) -> i32;
    #[link_name = "W32USER.DeleteEnhMetaFile"]
    fn DeleteEnhMetaFile(h: u32) -> i32;
    #[link_name = "W32USER.SaveDC"]
    fn SaveDC(dc: u32) -> i32;
    #[link_name = "W32USER.RestoreDC"]
    fn RestoreDC(dc: u32, n: i32) -> i32;
    #[link_name = "W32USER.SetMapMode"]
    fn SetMapMode(dc: u32, m: i32) -> i32;
    #[link_name = "W32USER.SetViewportOrgEx"]
    fn SetViewportOrgEx(dc: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.SetViewportExtEx"]
    fn SetViewportExtEx(dc: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.SetWindowOrgEx"]
    fn SetWindowOrgEx(dc: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.SetWindowExtEx"]
    fn SetWindowExtEx(dc: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.LPtoDP"]
    fn LPtoDP(dc: u32, p: *mut i32, n: i32) -> i32;
    #[link_name = "W32USER.IntersectClipRect"]
    fn IntersectClipRect(dc: u32, l: i32, t: i32, r: i32, b: i32) -> i32;
    #[link_name = "W32USER.SetStretchBltMode"]
    fn SetStretchBltMode(dc: u32, m: i32) -> i32;
    #[link_name = "W32USER.StretchDIBits"]
    fn StretchDIBits(dc: u32, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32;
    #[link_name = "W32USER.CreatePalette"]
    fn CreatePalette(p: *const u8) -> u32;
    #[link_name = "W32USER.RegisterClipboardFormatA"]
    fn RegisterClipboardFormatA(name: *const u8) -> u32;
}

// ---- A cached picture ----

/// One presentation: a format, its size in HIMETRIC and its data (a
/// metafile's bits, a DIB).
#[derive(Clone)]
pub struct Pres {
    cf: u32,
    aspect: u32,
    lindex: u32,
    advf: u32,
    w: i32,
    h: i32,
    data: Vec<u8>,
}

fn rd(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A stream's name: \1 or \2 and the rest.
pub fn name(lead: u16, s: &str) -> Vec<u16> {
    core::iter::once(lead).chain(s.encode_utf16()).chain([0]).collect()
}

pub fn pres_name(k: usize) -> Vec<u16> {
    name(2, &alloc::format!("OlePres{k:03}"))
}

pub fn read_stream(stg: usize, name: &[u16]) -> Option<Vec<u8>> {
    let mut s = 0usize;
    let r = unsafe { call_method(stg, 4, &[name.as_ptr() as usize, 0, STGM_READ_EXCL as usize, 0, &mut s as *mut usize as usize]) };
    if r != S_OK || s == 0 {
        return None;
    }
    let b = stream_bytes(s);
    unsafe { crate::release(s) };
    Some(b)
}

pub fn write_stream(stg: usize, name: &[u16], b: &[u8]) -> u32 {
    let mut s = 0usize;
    let r = unsafe { call_method(stg, 3, &[name.as_ptr() as usize, STGM_CREATE_EXCL as usize, 0, 0, &mut s as *mut usize as usize]) };
    if r != S_OK {
        return r;
    }
    let mut done = 0u32;
    let r = unsafe { call_method(s, 4, &[b.as_ptr() as usize, b.len(), &mut done as *mut u32 as usize]) };
    unsafe { crate::release(s) };
    r
}

impl Pres {
    /// From an OlePres stream (MS-OLEDS's OLEPresentationStream).
    fn parse(b: &[u8]) -> Option<Pres> {
        let n = rd(b, 0)?;
        let (cf, mut o) = match n {
            0 => (0, 4),
            0xffff_ffff | 0xffff_fffe => (rd(b, 4)?, 8),
            n => {
                let mut s = b.get(4..4usize.checked_add(n as usize)?)?.to_vec();
                s.push(0);
                (unsafe { RegisterClipboardFormatA(s.as_ptr()) }, 4 + n as usize)
            }
        };
        // The target device: its size, which counts itself.
        o = o.checked_add((rd(b, o)? as usize).max(4))?;
        let size = rd(b, o + 24)? as usize;
        Some(Pres {
            cf,
            aspect: rd(b, o)?,
            lindex: rd(b, o + 4)?,
            advf: rd(b, o + 8)?,
            w: rd(b, o + 16)? as i32,
            h: rd(b, o + 20)? as i32,
            data: b.get(o + 28..)?[..].iter().copied().take(size).collect(),
        })
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.data.len() + 40);
        for x in [u32::MAX, self.cf, 4, self.aspect, self.lindex, self.advf, 0, self.w as u32, self.h as u32, self.data.len() as u32] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v.extend_from_slice(&self.data);
        v
    }

    /// A picture of a DIB, its size from its pels (at 96 a inch unless it
    /// says).
    fn dib(data: &[u8]) -> Option<Pres> {
        let (w, h) = dib_size(data)?;
        let ppm = |o: usize| match rd(data, o) {
            Some(p) if rd(data, 0) >= Some(40) && (1000..100_000).contains(&p) => p as i64,
            _ => 3780,
        };
        Some(Pres {
            cf: CF_DIB,
            aspect: DVASPECT_CONTENT,
            lindex: u32::MAX,
            advf: 0,
            w: (w as i64 * 100_000 / ppm(24)) as i32,
            h: (h as i64 * 100_000 / ppm(28)) as i32,
            data: data.to_vec(),
        })
    }

    /// The picture in a storage medium's handle.
    pub fn of_handle(cf: u32, aspect: u32, h: usize) -> Option<Pres> {
        if h == 0 {
            return None;
        }
        let bits = |h: u32, f: unsafe extern "stdcall" fn(u32, u32, *mut u8) -> u32| {
            let mut b = alloc::vec![0u8; unsafe { f(h, 0, core::ptr::null_mut()) } as usize];
            unsafe { f(h, b.len() as u32, b.as_mut_ptr()) };
            b
        };
        let mut p = match cf {
            CF_METAFILEPICT => {
                let m = block_bytes(h);
                // METAFILEPICT: mode, extents, metafile.
                Pres { cf, aspect, lindex: u32::MAX, advf: 0, w: rd(&m, 4)? as i32, h: rd(&m, 8)? as i32, data: bits(rd(&m, HMF)?, GetMetaFileBitsEx) }
            }
            CF_ENHMETAFILE => {
                let data = bits(h as u32, GetEnhMetaFileBits);
                let f = |o| rd(&data, o).map(|v| v as i32);
                Pres { cf, aspect, lindex: u32::MAX, advf: 0, w: f(32)? - f(24)?, h: f(36)? - f(28)?, data }
            }
            CF_DIB => Pres::dib(&block_bytes(h))?,
            _ => return None,
        };
        p.aspect = aspect;
        (!p.data.is_empty()).then_some(p)
    }

    /// A handle with a copy of the picture: (tymed, handle).
    fn handle(&self) -> Option<(u32, usize)> {
        let (t, h) = match self.cf {
            CF_METAFILEPICT => {
                let mf = unsafe { SetMetaFileBitsEx(self.data.len() as u32, self.data.as_ptr()) };
                if mf == 0 {
                    return None;
                }
                (TYMED_MFPICT, metafilepict([8, self.w.unsigned_abs(), self.h.unsigned_abs()], mf))
            }
            CF_ENHMETAFILE => (TYMED_ENHMF, handle(unsafe { SetEnhMetaFileBits(self.data.len() as u32, self.data.as_ptr()) })),
            _ => (TYMED_HGLOBAL, new_block(&self.data, GMEM_MOVEABLE_SHARE)),
        };
        (h != 0).then_some((t, h))
    }

    /// Its colours as a LOGPALETTE: a DIB's table, or the palette a
    /// metafile makes.
    fn palette(&self) -> Option<Vec<u8>> {
        let d = &self.data;
        match self.cf {
            CF_DIB if rd(d, 0)? >= 40 => {
                let head = rd(d, 0)? as usize;
                let n = match rd(d, 12)? >> 16 {
                    b @ (1 | 4 | 8) => match rd(d, 32)? as usize {
                        0 => 1 << b,
                        n => n.min(1 << b),
                    },
                    _ => return None,
                };
                let mut v = alloc::vec![0, 3, n as u8, (n >> 8) as u8];
                for q in d.get(head..head + 4 * n)?.chunks(4) {
                    v.extend_from_slice(&[q[2], q[1], q[0], 0]);
                }
                Some(v)
            }
            CF_METAFILEPICT => {
                // (METAHEADER: 9 words; records: size in words, function.)
                let mut o = 18;
                loop {
                    let n = rd(d, o)? as usize;
                    if n < 3 {
                        return None;
                    }
                    if rd(d, o + 4)? & 0xffff == 0x00f7 {
                        let v = d.get(o + 6..o.checked_add(2 * n)?)?.to_vec();
                        let colors = (rd(&v, 0)? >> 16) as usize;
                        return (v.len() >= 4 + 4 * colors).then_some(v);
                    }
                    o = o.checked_add(n.checked_mul(2)?)?;
                }
            }
            _ => None,
        }
    }

    fn format(&self) -> Format {
        let t = match self.cf {
            CF_METAFILEPICT => TYMED_MFPICT,
            CF_ENHMETAFILE => TYMED_ENHMF,
            _ => TYMED_HGLOBAL,
        };
        Format { lindex: self.lindex, ..Format::new(self.cf, self.aspect, t) }
    }

    fn drawable(&self) -> bool {
        matches!(self.cf, CF_METAFILEPICT | CF_DIB | CF_ENHMETAFILE) && !self.data.is_empty()
    }

    /// Draw it into a rectangle (logical coordinates).
    fn draw(&self, dc: u32, r: [i32; 4]) -> bool {
        unsafe {
            match self.cf {
                CF_DIB => {
                    let Some((w, h)) = dib_size(&self.data) else { return false };
                    let Some(bits) = self.data.get(dib_bits(&self.data)..) else { return false };
                    let old = SetStretchBltMode(dc, 3);
                    let n = StretchDIBits(dc, r[0], r[1], r[2] - r[0], r[3] - r[1], 0, 0, w, h, bits.as_ptr(), self.data.as_ptr(), 0, 0x00cc_0020);
                    SetStretchBltMode(dc, old);
                    n > 0
                }
                CF_ENHMETAFILE => {
                    let h = SetEnhMetaFileBits(self.data.len() as u32, self.data.as_ptr());
                    let ok = h != 0 && PlayEnhMetaFile(dc, h, r.as_ptr()) != 0;
                    DeleteEnhMetaFile(h);
                    ok
                }
                _ => {
                    let h = SetMetaFileBitsEx(self.data.len() as u32, self.data.as_ptr());
                    if h == 0 {
                        return false;
                    }
                    // The metafile's window (its own, or the picture's
                    // size) fills the rectangle.
                    let mut p = r;
                    LPtoDP(dc, p.as_mut_ptr(), 2);
                    let saved = SaveDC(dc);
                    IntersectClipRect(dc, r[0], r[1], r[2], r[3]);
                    SetMapMode(dc, 8);
                    SetWindowOrgEx(dc, 0, 0, 0);
                    SetWindowExtEx(dc, self.w.abs().max(1), self.h.abs().max(1), 0);
                    SetViewportOrgEx(dc, p[0], p[1], 0);
                    SetViewportExtEx(dc, p[2] - p[0], p[3] - p[1], 0);
                    let ok = PlayMetaFile(dc, h) != 0;
                    RestoreDC(dc, saved);
                    DeleteMetaFile(h);
                    ok
                }
            }
        }
    }
}

/// A DIB's width and height (unsigned).
fn dib_size(b: &[u8]) -> Option<(i32, i32)> {
    if rd(b, 0)? == 12 {
        let v = rd(b, 4)?;
        return Some(((v & 0xffff) as i32, (v >> 16) as i32));
    }
    Some((rd(b, 4)? as i32, (rd(b, 8)? as i32).abs()))
}

/// Where a packed DIB's pels begin.
fn dib_bits(b: &[u8]) -> usize {
    let head = rd(b, 0).unwrap_or(40) as usize;
    let (bpp, entry, used, comp) = if head == 12 {
        (rd(b, 8).unwrap_or(0) >> 16, 3, 0, 0)
    } else {
        (rd(b, 12).unwrap_or(0) >> 16, 4, rd(b, 32).unwrap_or(0) as usize, rd(b, 16).unwrap_or(0))
    };
    let colors = match (used, bpp) {
        (0, 1 | 4 | 8) => 1 << bpp,
        (n, _) => n.min(256),
    };
    head + colors * entry + if comp == 3 && head == 40 { 12 } else { 0 }
}

/// A TYMED_MFPICT or _ENHMF handle's contents: the METAFILEPICT's mode
/// and extents, and the metafile's bits (oleproxy.rs).
pub fn picture_bits(tymed: u32, h: usize) -> Option<([u32; 3], Vec<u8>)> {
    let mode = if tymed == TYMED_MFPICT { rd(&block_bytes(h), 0)? } else { 0 };
    let p = Pres::of_handle(if tymed == TYMED_MFPICT { CF_METAFILEPICT } else { CF_ENHMETAFILE }, 1, h)?;
    Some(([mode, p.w as u32, p.h as u32], p.data))
}

/// A METAFILEPICT: its mode and extents, and its metafile.
fn metafilepict(head: [u32; 3], mf: u32) -> usize {
    let mut b: Vec<u8> = head.iter().flat_map(|v| v.to_le_bytes()).collect();
    b.resize(HMF, 0);
    b.extend_from_slice(&handle(mf).to_le_bytes());
    new_block(&b, GMEM_MOVEABLE_SHARE)
}

/// A handle made from them.
pub fn picture_handle(tymed: u32, head: [u32; 3], bits: &[u8]) -> usize {
    unsafe {
        if tymed == TYMED_ENHMF {
            return handle(SetEnhMetaFileBits(bits.len() as u32, bits.as_ptr()));
        }
        let mf = SetMetaFileBitsEx(bits.len() as u32, bits.as_ptr());
        if mf == 0 {
            return 0;
        }
        metafilepict(head, mf)
    }
}

/// The cached pictures of a storage.
fn load_pres(stg: usize) -> Vec<Pres> {
    (0..).map_while(|k| read_stream(stg, &pres_name(k))).filter_map(|b| Pres::parse(&b)).collect()
}

// ---- The object ----

/// One interface: its methods and its object.
#[repr(C)]
struct Face {
    vtbl: *const usize,
    obj: *mut Handler,
}

const FACES: usize = 8;

#[repr(C)]
struct Handler {
    /// The (inner) IUnknown, IOleObject, IPersistStorage, IViewObject2,
    /// IDataObject, IOleCache2, IRunnableObject, IOleLink.
    faces: [Face; FACES],
    refs: u32,
    outer: usize,
    clsid: Guid,
    /// The storage (a reference), the client site (another).
    stg: usize,
    site: usize,
    pres: Vec<Pres>,
    extent: Option<[i32; 2]>,
    dirty: bool,
    /// The advise holder, the data advise holder, the view's sink.
    advise: usize,
    data_advise: usize,
    /// The data advise holder's connections, each also one on the running
    /// server.
    taps: Vec<Tap>,
    view: (u32, u32, usize),
    /// The storage is a new object's (InitNew).
    fresh: bool,
    /// SetHostNames' names.
    names: [Vec<u16>; 2],
    server: Server,
    /// A linked object's source; `clsid` is the source's class.
    link: Option<Link>,
    /// Our sink's data connections on the running server.
    watched: Vec<u32>,
}

/// A client's connection to the data's changes: the holder's number, what
/// it asked for, its sink (the holder's reference) and the number of the
/// connection on the server (0: not running, or it refused).
struct Tap {
    conn: u32,
    format: Format,
    advf: u32,
    sink: usize,
    there: u32,
}

/// The running object in its server (zeros: it isn't running): its
/// IOleObject, IDataObject and IPersistStorage, and our sink there.
#[derive(Clone, Copy, Default)]
struct Server {
    ole: usize,
    data: usize,
    persist: usize,
    sink: usize,
    conn: u32,
}

/// An object of a class (aggregated by `outer`, when there is one): its
/// own IUnknown.
fn new(clsid: Guid, outer: usize) -> usize {
    let vt = [U_VTBL.ptr(), O_VTBL.ptr(), P_VTBL.ptr(), V_VTBL.ptr(), D_VTBL.ptr(), C_VTBL.ptr(), R_VTBL.ptr(), L_VTBL.ptr()];
    let b = Box::into_raw(Box::new(Handler {
        faces: vt.map(|vtbl| Face { vtbl, obj: core::ptr::null_mut() }),
        refs: 1,
        outer,
        clsid,
        stg: 0,
        site: 0,
        pres: Vec::new(),
        extent: None,
        dirty: false,
        advise: 0,
        data_advise: 0,
        taps: Vec::new(),
        view: (0, 0, 0),
        fresh: false,
        names: [Vec::new(), Vec::new()],
        server: Server::default(),
        link: None,
        watched: Vec::new(),
    }));
    for f in unsafe { &mut (*b).faces } {
        f.obj = b;
    }
    b as usize
}

impl Face {
    #[allow(clippy::mut_from_ref)]
    fn h(&self) -> &mut Handler {
        unsafe { &mut *self.obj }
    }
}

/// Replace a held interface pointer (the new one gets a reference).
fn hold(slot: &mut usize, p: usize) {
    if p != 0 {
        unsafe { crate::add_ref(p) };
    }
    let old = core::mem::replace(slot, p);
    if old != 0 {
        unsafe { crate::release(old) };
    }
}

impl Handler {
    /// The picture for an aspect.
    fn picture(&self, aspect: u32) -> Option<&Pres> {
        self.pres.iter().find(|p| p.aspect == aspect && p.drawable())
    }

    /// Run the object in its class's server.
    fn start(&mut self) -> u32 {
        if self.server.ole != 0 {
            return S_OK;
        }
        if self.link.is_some() {
            return self.bind();
        }
        if self.clsid == CLSID_STATIC_METAFILE || self.clsid == CLSID_STATIC_DIB {
            return REGDB_E_CLASSNOTREG;
        }
        let mut ole = 0usize;
        let r = unsafe { crate::com::CoCreateInstance(&self.clsid, 0, CLSCTX_LOCAL_SERVER, &IID_IOLEOBJECT, &mut ole) };
        if r != S_OK {
            // (A package needs no server: package.rs.)
            return if self.clsid == CLSID_PACKAGE { S_OK } else { r };
        }
        let persist = unsafe { crate::query(ole, &IID_IPERSISTSTORAGE) };
        let mut misc = 0u32;
        unsafe { crate::ole2::OleRegGetMiscStatus(&self.clsid, DVASPECT_CONTENT, &mut misc) };
        let site_first = misc & 0x2_0000 != 0; // OLEMISC_SETCLIENTSITEFIRST
        if site_first && self.site != 0 {
            unsafe { call_method(ole, 3, &[self.site]) };
        }
        let mut r = S_OK;
        if self.stg != 0 && persist != 0 {
            r = unsafe { call_method(persist, if self.fresh { 5 } else { 6 }, &[self.stg]) };
        }
        if crate::tracing() {
            crate::trace(format_args!("default handler: running, load {r:#x}"));
        }
        if r & 0x8000_0000 != 0 {
            unsafe {
                if persist != 0 {
                    crate::release(persist);
                }
                call_method(ole, 6, &[1]); // Close(OLECLOSE_NOSAVE)
                crate::release(ole);
            }
            return r;
        }
        let sink = Sink::make(self);
        let mut conn = 0u32;
        unsafe {
            if !site_first && self.site != 0 {
                call_method(ole, 3, &[self.site]);
            }
            if !self.names[0].is_empty() {
                let [app, obj] = &self.names;
                call_method(ole, 5, &[app.as_ptr() as usize, if obj.is_empty() { 0 } else { obj.as_ptr() as usize }]);
            }
            call_method(ole, 19, &[sink, &mut conn as *mut u32 as usize]);
        }
        self.server = Server { ole, data: unsafe { crate::query(ole, &IID_IDATAOBJECT) }, persist, sink, conn };
        for k in 0..self.pres.len() {
            self.watch(k);
        }
        for k in 0..self.taps.len() {
            self.tap(k);
        }
        S_OK
    }

    /// Run a linked object: bind to its source.
    fn bind(&mut self) -> u32 {
        let Some(mk) = self.link.as_ref().map(|l| l.mk) else { return OLE_E_NOTRUNNING };
        let mut ole = 0usize;
        let r = unsafe { crate::moniker::BindMoniker(mk, 0, &IID_IOLEOBJECT, &mut ole) };
        if crate::tracing() {
            crate::trace(format_args!("link: bound to its source: {r:#x}"));
        }
        if r != S_OK {
            return r;
        }
        let mut class = IID_IUNKNOWN;
        if unsafe { call_method(ole, 15, &[&mut class as *mut Guid as usize]) } == S_OK && class != IID_IUNKNOWN {
            self.clsid = class;
        }
        let (sink, mut conn) = (Sink::make(self), 0u32);
        unsafe { call_method(ole, 19, &[sink, &mut conn as *mut u32 as usize]) };
        self.server = Server { ole, data: unsafe { crate::query(ole, &IID_IDATAOBJECT) }, persist: 0, sink, conn };
        // (As Windows does: a manual link's pictures wait for Update; a
        // client's own sinks are told of changes all the same.)
        if self.automatic() {
            for k in 0..self.pres.len() {
                self.watch(k);
            }
        }
        for k in 0..self.taps.len() {
            self.tap(k);
        }
        S_OK
    }

    /// Not a link updated by hand.
    fn automatic(&self) -> bool {
        self.link.as_ref().is_none_or(|l| l.options == OLEUPDATE_ALWAYS)
    }

    /// Let a link's source go: it stays open if someone else has it.
    fn unbind(&mut self) {
        let Server { ole, data, conn, .. } = self.server;
        if ole == 0 {
            return;
        }
        let conns: Vec<u32> = self.watched.drain(..).chain(self.taps.iter().map(|t| t.there).filter(|&c| c != 0)).collect();
        unsafe {
            for c in conns {
                call_method(data, 10, &[c as usize]); // DUnadvise
            }
            if conn != 0 {
                call_method(ole, 20, &[conn as usize]); // Unadvise
            }
        }
        self.stop();
    }

    /// Bring a linked object up to date, bound for that if it wasn't.
    fn refresh(&mut self) -> u32 {
        let was = self.server.ole != 0;
        let r = self.bind_for_update(was);
        if r != S_OK {
            return r;
        }
        let formats: Vec<Format> = self.pres.iter().filter(|p| p.cf != 0).map(Pres::format).collect();
        for f in formats {
            self.changed(f, core::ptr::null());
        }
        if let Some(l) = &mut self.link {
            l.time = link::source_time(l.mk);
        }
        self.dirty = true;
        if self.data_advise != 0 {
            let me = &self.faces[4] as *const Face as usize;
            unsafe { call_method(self.data_advise, 6, &[me, 0, 0]) }; // SendOnDataChange
        }
        if !was {
            self.unbind();
        }
        S_OK
    }

    fn bind_for_update(&mut self, was: bool) -> u32 {
        if was { S_OK } else { self.bind() }
    }

    /// Connect a client's sink to the running server itself: the server
    /// says when its data changes, whatever the format, and gives the data
    /// along if asked. (Word caches no picture here: it takes a new one
    /// when this tells it.)
    fn tap(&mut self, k: usize) {
        let data = self.server.data;
        if data == 0 {
            return;
        }
        let Tap { format, advf, sink, .. } = self.taps[k];
        let mut conn = 0u32;
        let r = unsafe { call_method(data, 9, &[format.ptr(), advf as usize, sink, &mut conn as *mut u32 as usize]) };
        if crate::tracing() {
            crate::trace(format_args!("default handler: the client's DAdvise format {} {advf:#x}: {r:#x}", format.cf));
        }
        if let Some(t) = self.taps.get_mut(k).filter(|_| r == S_OK) {
            t.there = conn;
        }
    }

    /// Have the server tell when a picture's data changes.
    fn watch(&mut self, k: usize) {
        let Server { data, sink, .. } = self.server;
        if data == 0 {
            return;
        }
        // A place for any picture: the best format the server has.
        if self.pres[k].cf == 0 && self.pres[k].data.is_empty() {
            let aspect = self.pres[k].aspect;
            for (cf, t) in [(CF_METAFILEPICT, TYMED_MFPICT), (CF_ENHMETAFILE, TYMED_ENHMF), (CF_DIB, TYMED_HGLOBAL)] {
                let f = Format::new(cf, aspect, t);
                if unsafe { call_method(data, 5, &[f.ptr()]) } == S_OK {
                    self.pres[k].cf = cf;
                    break;
                }
            }
        }
        let p = &self.pres[k];
        if p.cf == 0 {
            return;
        }
        let mut advf = p.advf & (ADVF_NODATA | ADVF_PRIMEFIRST | ADVF_DATAONSTOP);
        if p.data.is_empty() {
            advf |= ADVF_PRIMEFIRST;
        } else {
            advf &= !ADVF_PRIMEFIRST;
        }
        let (f, mut conn) = (p.format(), 0u32);
        let r = unsafe { call_method(data, 9, &[f.ptr(), advf as usize, sink, &mut conn as *mut u32 as usize]) };
        if crate::tracing() {
            crate::trace(format_args!("default handler: DAdvise format {} {advf:#x}: {r:#x}", f.cf));
        }
        if r == S_OK && conn != 0 {
            self.watched.push(conn);
        }
    }

    /// New data from the server (a medium, or none: asked for).
    fn changed(&mut self, f: Format, m: *const Medium) {
        let mut own = Medium::NONE;
        let mut h = if m.is_null() { 0 } else { unsafe { (*m).h } };
        if h == 0 && self.server.data != 0 && self.pres.iter().any(|p| p.cf == f.cf && p.aspect == f.aspect) {
            if unsafe { call_method(self.server.data, 3, &[f.ptr(), own.ptr()]) } == S_OK {
                h = own.h;
            }
        }
        let new = Pres::of_handle(f.cf, f.aspect, h);
        if own.tymed != 0 {
            unsafe { ReleaseStgMedium(&mut own) };
        }
        if crate::tracing() {
            crate::trace(format_args!("default handler: new data, format {} {:?}", f.cf, new.as_ref().map(|p| (p.w, p.h, p.data.len()))));
        }
        if let (Some(mut n), Some(p)) = (new, self.pres.iter_mut().find(|p| p.cf == f.cf && p.aspect == f.aspect)) {
            n.advf = p.advf;
            n.lindex = p.lindex;
            *p = n;
            self.dirty = true;
            if let Some(l) = &mut self.link {
                l.time = link::source_time(l.mk);
            }
            let (aspects, _, sink) = self.view;
            if sink != 0 && aspects & f.aspect != 0 {
                unsafe { call_method(sink, 4, &[f.aspect as usize, u32::MAX as usize]) }; // OnViewChange
            }
        }
    }

    /// The server's object is let go (its references and our sink).
    fn stop(&mut self) {
        // (Volatile: the server may have closed, and come here, during a
        // call whose caller still borrows the handler.)
        let s = unsafe { core::ptr::read_volatile(&self.server) };
        unsafe { core::ptr::write_volatile(&mut self.server, Server::default()) };
        if s.ole == 0 {
            return;
        }
        self.taps.iter_mut().for_each(|t| t.there = 0);
        self.watched.clear();
        unsafe {
            (*(s.sink as *mut Sink)).obj = core::ptr::null_mut();
            for p in [s.data, s.persist, s.ole, s.sink] {
                if p != 0 {
                    crate::release(p);
                }
            }
        }
    }

    fn cleanup(&mut self) {
        if self.link.is_some() {
            self.unbind();
        }
        if self.server.ole != 0 && self.server.conn != 0 {
            unsafe { call_method(self.server.ole, 20, &[self.server.conn as usize]) }; // Unadvise
        }
        self.stop();
        for s in [&mut self.stg, &mut self.site, &mut self.advise, &mut self.data_advise, &mut self.view.2] {
            hold(s, 0);
        }
    }
}

/// The handler's IAdviseSink, which its server has: an object of its own
/// that outlives the handler if the server keeps it.
#[repr(C)]
struct Sink {
    vtbl: *const usize,
    refs: u32,
    obj: *mut Handler,
}

impl Sink {
    fn make(h: *mut Handler) -> usize {
        Box::into_raw(Box::new(Sink { vtbl: S_VTBL.ptr(), refs: 1, obj: h })) as usize
    }

    /// The handler, kept alive for `f`.
    fn with(&self, f: impl FnOnce(&mut Handler)) {
        if !self.obj.is_null() {
            busy(unsafe { &(*self.obj).faces[0] }, |h| {
                f(h);
                S_OK
            });
        }
    }
}

/// `f` with one more reference on the object: what it calls may let the
/// container release the object.
fn busy(this: &Face, f: impl FnOnce(&mut Handler) -> u32) -> u32 {
    let unk = &this.h().faces[0];
    u_addref(unk);
    let r = f(this.h());
    u_release(unk);
    r
}

unsafe extern "stdcall" fn s_query(this: &mut Sink, iid: *const Guid, o: *mut usize) -> u32 {
    if iid.is_null() || o.is_null() {
        return E_POINTER;
    }
    let g = unsafe { *iid };
    if g != IID_IUNKNOWN && g != IID_IADVISESINK {
        put(o, 0);
        return E_NOINTERFACE;
    }
    this.refs += 1;
    put(o, this as *mut Sink as usize)
}

extern "stdcall" fn s_addref(this: &mut Sink) -> u32 {
    this.refs += 1;
    this.refs
}

extern "stdcall" fn s_release(this: *mut Sink) -> u32 {
    let s = unsafe { &mut *this };
    s.refs -= 1;
    if s.refs == 0 {
        drop(unsafe { Box::from_raw(this) });
        return 0;
    }
    s.refs
}

extern "stdcall" fn s_data(this: &Sink, f: *const Format, m: *const Medium) -> u32 {
    if !f.is_null() {
        let f = read_format(f);
        this.with(|h| h.changed(f, m));
    }
    S_OK
}

extern "stdcall" fn s_view(_this: &Sink, _aspect: u32, _lindex: i32) -> u32 {
    S_OK
}

extern "stdcall" fn s_rename(this: &Sink, mk: usize) -> u32 {
    this.with(|h| {
        // A link follows its source to its new name.
        if let Some(l) = h.link.as_mut().filter(|_| mk != 0) {
            hold(&mut l.mk, mk);
            h.dirty = true;
        }
        if h.advise != 0 {
            unsafe { call_method(h.advise, 6, &[mk]) };
        }
    });
    S_OK
}

extern "stdcall" fn s_save(this: &Sink) -> u32 {
    this.with(|h| {
        // An automatic link's pictures are those of what was saved now.
        let automatic = h.automatic();
        if let Some(l) = h.link.as_mut().filter(|_| automatic) {
            l.time = link::source_time(l.mk);
            h.dirty = true;
        }
        if h.advise != 0 {
            unsafe { call_method(h.advise, 7, &[]) };
        }
    });
    S_OK
}

extern "stdcall" fn s_close(this: &Sink) -> u32 {
    if crate::tracing() {
        crate::trace(format_args!("default handler: the server closed"));
    }
    this.with(|h| {
        if h.advise != 0 {
            unsafe { call_method(h.advise, 8, &[]) };
        }
        h.stop();
    });
    S_OK
}

/// The inner IUnknown's QueryInterface.
unsafe extern "stdcall" fn u_query(this: &Face, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { *iid };
    let k = if g == IID_IUNKNOWN {
        0
    } else if g == IID_IOLEOBJECT {
        1
    } else if g == IID_IPERSISTSTORAGE || g == IID_IPERSIST {
        2
    } else if g == IID_IVIEWOBJECT || g == IID_IVIEWOBJECT2 {
        3
    } else if g == IID_IDATAOBJECT {
        4
    } else if g == IID_IOLECACHE || g == IID_IOLECACHE2 {
        5
    } else if g == IID_IRUNNABLEOBJECT {
        6
    } else if g == IID_IOLELINK && this.h().link.is_some() {
        7
    } else {
        // Its server's other interfaces, while it runs (IDispatch...).
        unsafe { *o = 0 };
        let s = this.h().server.ole;
        if crate::tracing() {
            crate::trace(format_args!("default handler: asked for {}", alloc::string::String::from_utf16_lossy(&crate::com::guid_string(&g))));
        }
        return if s == 0 { E_NOINTERFACE } else { unsafe { call_method(s, 0, &[iid as usize, o as usize]) } };
    };
    let f = &this.h().faces[k] as *const Face as usize;
    unsafe {
        crate::add_ref(f);
        *o = f;
    }
    S_OK
}

extern "stdcall" fn u_addref(this: &Face) -> u32 {
    this.h().refs += 1;
    this.h().refs
}

extern "stdcall" fn u_release(this: &Face) -> u32 {
    let h = this.h();
    h.refs -= 1;
    if h.refs > 0 {
        return h.refs;
    }
    // (The sinks may look at the object once more.)
    h.refs = 0x4000_0000;
    h.cleanup();
    drop(unsafe { Box::from_raw(this.obj) });
    0
}

/// The other interfaces' IUnknown methods: the controlling object's.
unsafe extern "stdcall" fn f_query(this: &Face, iid: *const Guid, o: *mut usize) -> u32 {
    let h = this.h();
    if h.outer != 0 { unsafe { call_method(h.outer, 0, &[iid as usize, o as usize]) } } else { unsafe { u_query(this, iid, o) } }
}

unsafe extern "stdcall" fn f_addref(this: &Face) -> u32 {
    let h = this.h();
    if h.outer != 0 { unsafe { call_method(h.outer, 1, &[]) } } else { u_addref(this) }
}

unsafe extern "stdcall" fn f_release(this: &Face) -> u32 {
    let h = this.h();
    if h.outer != 0 { unsafe { call_method(h.outer, 2, &[]) } } else { u_release(this) }
}

fn put<T>(o: *mut T, v: T) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = v };
    S_OK
}

// ---- IOleObject ----

extern "stdcall" fn o_set_site(this: &Face, site: usize) -> u32 {
    let h = this.h();
    hold(&mut h.site, site);
    // (A link's source has no business with the link's container.)
    if h.server.ole != 0 && h.link.is_none() { unsafe { call_method(h.server.ole, 3, &[site]) } } else { S_OK }
}

extern "stdcall" fn o_get_site(this: &Face, o: *mut usize) -> u32 {
    let s = this.h().site;
    if s != 0 && !o.is_null() {
        unsafe { crate::add_ref(s) };
    }
    put(o, s)
}

extern "stdcall" fn o_names(this: &Face, app: usize, obj: usize) -> u32 {
    let h = this.h();
    h.names = [app, obj].map(|p| match p {
        0 => Vec::new(),
        p => unsafe { crate::wstr(p as *const u16) }.iter().copied().chain([0]).collect(),
    });
    if h.server.ole != 0 && h.link.is_none() { unsafe { call_method(h.server.ole, 5, &[app, obj]) } } else { S_OK }
}

/// Close: the server's object closes (saving through the site as `save`
/// says); without one, what's dirty is saved.
extern "stdcall" fn o_close(this: &Face, save: u32) -> u32 {
    busy(this, |h| {
        if h.link.is_some() {
            h.unbind();
        }
        if h.server.ole != 0 {
            let r = unsafe { call_method(h.server.ole, 6, &[save as usize]) };
            h.stop();
            return r;
        }
        if h.dirty && save != 1 && h.site != 0 {
            unsafe { call_method(h.site, 3, &[]) }; // IOleClientSite::SaveObject
        }
        S_OK
    })
}

extern "stdcall" fn o_set_moniker(_this: &Face, _which: u32, _mk: usize) -> u32 {
    S_OK
}

extern "stdcall" fn o_get_moniker(this: &Face, assign: u32, which: u32, o: *mut usize) -> u32 {
    let s = this.h().site;
    if s == 0 {
        put(o, 0);
        return 0x8000_4005;
    }
    unsafe { call_method(s, 4, &[assign as usize, which as usize, o as usize]) }
}

extern "stdcall" fn o_init_data(this: &Face, data: usize, create: i32, res: u32) -> u32 {
    running(this, |s| unsafe { call_method(s.ole, 9, &[data, create as usize, res as usize]) })
}

extern "stdcall" fn o_clip_data(this: &Face, res: u32, o: *mut usize) -> u32 {
    put(o, 0);
    running(this, |s| unsafe { call_method(s.ole, 10, &[res as usize, o as usize]) })
}

/// A call to the server, if the object runs.
fn running(this: &Face, f: impl FnOnce(Server) -> u32) -> u32 {
    busy(this, |h| if h.server.ole == 0 { OLE_E_NOTRUNNING } else { f(h.server) })
}

/// Update: the object runs and renews what it has.
extern "stdcall" fn o_update(this: &Face) -> u32 {
    busy(this, |h| match if h.link.is_some() { return h.refresh() } else { h.start() } {
        S_OK if h.server.ole == 0 => S_OK, // a package
        S_OK => unsafe { call_method(h.server.ole, 13, &[]) },
        r => r,
    })
}

extern "stdcall" fn o_up_to_date(this: &Face) -> u32 {
    if let Some(l) = &this.h().link {
        let t = link::source_time(l.mk);
        // (Also a file older than that one: put back, or copied over it.)
        return if t != 0 && t == l.time { S_OK } else { S_FALSE };
    }
    running(this, |s| unsafe { call_method(s.ole, 14, &[]) })
}

/// DoVerb: the server does it.
extern "stdcall" fn o_do_verb(this: &Face, verb: i32, msg: usize, site: usize, lindex: i32, parent: u32, rc: usize) -> u32 {
    busy(this, |h| {
        // OLEIVERB_HIDE, _DISCARDUNDOSTATE: nothing to hide.
        if h.server.ole == 0 && (verb == -3 || verb == -6) {
            return S_OK;
        }
        let mut r = h.start();
        if r == S_OK && h.server.ole == 0 {
            r = crate::package::open(h.stg, parent);
        } else if r == S_OK {
            r = unsafe { call_method(h.server.ole, 11, &[verb as usize, msg, site, lindex as usize, parent as usize, rc]) };
        }
        if crate::tracing() {
            crate::trace(format_args!("default handler: DoVerb {verb}: {r:#x}"));
        }
        r
    })
}

extern "stdcall" fn o_enum_verbs(this: &Face, o: *mut usize) -> u32 {
    unsafe { crate::ole2::OleRegEnumVerbs(&this.h().clsid, o) }
}

extern "stdcall" fn o_user_class(this: &Face, o: *mut Guid) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = this.h().clsid };
    S_OK
}

/// GetUserType: the registry's name for the class, else the storage's.
extern "stdcall" fn o_user_type(this: &Face, form: u32, o: *mut usize) -> u32 {
    let h = this.h();
    let r = unsafe { crate::ole2::OleRegGetUserType(&h.clsid, form, o) };
    if r == S_OK || h.stg == 0 {
        return r;
    }
    unsafe { crate::storage::ReadFmtUserTypeStg(h.stg, core::ptr::null_mut(), o) }
}

extern "stdcall" fn o_set_extent(this: &Face, aspect: u32, p: *const [i32; 2]) -> u32 {
    if p.is_null() || aspect != DVASPECT_CONTENT {
        return E_INVALIDARG;
    }
    if this.h().link.is_some() {
        return 0x8000_4005; // the source's size is its own
    }
    // (Only a running object changes its size.)
    running(this, |s| unsafe { call_method(s.ole, 17, &[aspect as usize, p as usize]) })
}

extern "stdcall" fn o_get_extent(this: &Face, aspect: u32, o: *mut [i32; 2]) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let h = this.h();
    if h.server.ole != 0 && unsafe { call_method(h.server.ole, 18, &[aspect as usize, o as usize]) } == S_OK {
        return S_OK;
    }
    match h.picture(aspect).map(|p| [p.w.abs(), p.h.abs()]).or(h.extent) {
        Some(e) => {
            unsafe { *o = e };
            S_OK
        }
        None => {
            unsafe { *o = [0, 0] };
            OLE_E_BLANK
        }
    }
}

extern "stdcall" fn o_advise(this: &Face, sink: usize, conn: *mut u32) -> u32 {
    let h = this.h();
    if h.advise == 0 {
        let r = unsafe { crate::ole2::CreateOleAdviseHolder(&mut h.advise) };
        if r != S_OK {
            return r;
        }
    }
    let r = unsafe { call_method(h.advise, 3, &[sink, conn as usize]) };
    if crate::tracing() {
        crate::trace(format_args!("default handler: Advise: {r:#x}"));
    }
    r
}

extern "stdcall" fn o_unadvise(this: &Face, conn: u32) -> u32 {
    let a = this.h().advise;
    if a == 0 { OLE_E_NOCONNECTION } else { unsafe { call_method(a, 4, &[conn as usize]) } }
}

extern "stdcall" fn o_enum_advise(this: &Face, o: *mut usize) -> u32 {
    put(o, 0);
    let a = this.h().advise;
    if a == 0 { S_OK } else { unsafe { call_method(a, 5, &[o as usize]) } }
}

extern "stdcall" fn o_misc(this: &Face, aspect: u32, o: *mut u32) -> u32 {
    let g = this.h().clsid;
    if g == CLSID_STATIC_METAFILE || g == CLSID_STATIC_DIB {
        return put(o, 8 | 0x10); // STATIC, CANTLINKINSIDE
    }
    let r = unsafe { crate::ole2::OleRegGetMiscStatus(&g, aspect, o) };
    if this.h().link.is_some() && !o.is_null() {
        // (Also of a source whose class is not registered.)
        unsafe { *o = 0x40 | if r == S_OK { *o } else { 0 } }; // OLEMISC_ISLINKOBJECT
        return S_OK;
    }
    r
}

extern "stdcall" fn o_color_scheme(_this: &Face, _p: usize) -> u32 {
    S_OK
}

// ---- IPersistStorage ----

extern "stdcall" fn p_class(this: &Face, o: *mut Guid) -> u32 {
    if this.h().link.is_none() || o.is_null() {
        return o_user_class(this, o);
    }
    unsafe { *o = CLSID_STDOLELINK };
    S_OK
}

extern "stdcall" fn p_dirty(this: &Face) -> u32 {
    let h = this.h();
    let there = h.server.persist != 0 && unsafe { call_method(h.server.persist, 4, &[]) } == S_OK;
    if h.dirty || there { S_OK } else { S_FALSE }
}

extern "stdcall" fn p_init_new(this: &Face, stg: usize) -> u32 {
    let h = this.h();
    hold(&mut h.stg, stg);
    h.dirty = true;
    h.fresh = true;
    S_OK
}

extern "stdcall" fn p_load(this: &Face, stg: usize) -> u32 {
    if stg == 0 {
        return E_INVALIDARG;
    }
    let h = this.h();
    hold(&mut h.stg, stg);
    h.pres = load_pres(stg);
    if h.clsid == CLSID_STDOLELINK {
        if let Some((l, class)) = read_stream(stg, &name(1, "Ole")).and_then(|b| link::parse(&b)) {
            h.clsid = class.unwrap_or(CLSID_STDOLELINK);
            h.link = Some(l);
        }
        if crate::tracing() {
            crate::trace(format_args!("link: loaded, its source {}", if h.link.is_some() { "known" } else { "not known" }));
        }
    }
    h.dirty = false;
    h.fresh = false;
    if crate::tracing() {
        crate::trace(format_args!("default handler: {} pictures {:?}", h.pres.len(), h.pres.first().map(|p| (p.cf, p.aspect, p.w, p.h, p.data.len()))));
    }
    S_OK
}

/// Save: the object's own storage into another, and the cache.
extern "stdcall" fn p_save(this: &Face, stg: usize, same: i32) -> u32 {
    if stg == 0 {
        return E_INVALIDARG;
    }
    let h = this.h();
    if h.server.persist != 0 {
        let r = unsafe { call_method(h.server.persist, 7, &[stg, same as usize]) };
        if crate::tracing() {
            crate::trace(format_args!("default handler: Save by the server (the same {same}): {r:#x}"));
        }
        if r & 0x8000_0000 != 0 {
            return r;
        }
        h.fresh = false;
    } else if same == 0 && h.stg != 0 && h.stg != stg {
        let r = unsafe { call_method(h.stg, 7, &[0, 0, 0, stg]) };
        if r != S_OK {
            return r;
        }
    }
    if let Some(l) = &h.link {
        let r = write_stream(stg, &name(1, "Ole"), &link::bytes(l, &h.clsid));
        if r != S_OK {
            return r;
        }
    }
    if h.dirty || (h.server.persist != 0 && same == 0) {
        for (k, p) in h.pres.iter().enumerate() {
            let r = write_stream(stg, &pres_name(k), &p.bytes());
            if r != S_OK {
                return r;
            }
        }
        if same != 0 {
            h.dirty = false;
        }
    }
    S_OK
}

extern "stdcall" fn p_completed(this: &Face, stg: usize) -> u32 {
    let s = this.h().server.persist;
    if s != 0 {
        unsafe { call_method(s, 8, &[stg]) };
    }
    if stg != 0 {
        hold(&mut this.h().stg, stg);
        this.h().dirty = false;
    }
    S_OK
}

extern "stdcall" fn p_hands_off(this: &Face) -> u32 {
    let s = this.h().server.persist;
    if s != 0 {
        unsafe { call_method(s, 9, &[]) };
    }
    hold(&mut this.h().stg, 0);
    S_OK
}

// ---- IViewObject2 ----

extern "stdcall" fn v_draw(this: &Face, aspect: u32, _lindex: i32, _pv: usize, _ptd: usize, _target: usize, dc: u32, rc: *const [i32; 4], _w: usize, _f: usize, _c: usize) -> u32 {
    if rc.is_null() {
        return E_INVALIDARG;
    }
    let Some(p) = this.h().picture(aspect).cloned() else { return OLE_E_BLANK };
    let ok = p.draw(dc, unsafe { rc.read_unaligned() });
    if !ok && crate::tracing() {
        crate::trace(format_args!("default handler: the picture (format {}) wasn't drawn", p.cf));
    }
    S_OK
}

/// GetColorSet: the picture's colours as a LOGPALETTE (CoTaskMemAlloc'd),
/// S_FALSE when it has no table of them.
extern "stdcall" fn v_colors(this: &Face, aspect: u32, _l: i32, _pv: usize, _ptd: usize, _dc: u32, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    let Some(p) = this.h().picture(aspect) else { return OLE_E_BLANK };
    let Some(b) = p.palette() else { return S_FALSE };
    let m = crate::com::CoTaskMemAlloc(b.len());
    if m.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), m, b.len()) };
    put(o, m as usize)
}

extern "stdcall" fn v_freeze(_this: &Face, _a: u32, _l: i32, _pv: usize, o: *mut u32) -> u32 {
    put(o, 1);
    S_OK
}

extern "stdcall" fn v_unfreeze(_this: &Face, _k: u32) -> u32 {
    S_OK
}

extern "stdcall" fn v_set_advise(this: &Face, aspects: u32, advf: u32, sink: usize) -> u32 {
    let v = &mut this.h().view;
    v.0 = aspects;
    v.1 = advf;
    hold(&mut v.2, sink);
    if crate::tracing() {
        crate::trace(format_args!("default handler: SetAdvise {aspects:#x} {advf:#x} {}", sink != 0));
    }
    S_OK
}

extern "stdcall" fn v_get_advise(this: &Face, aspects: *mut u32, advf: *mut u32, sink: *mut usize) -> u32 {
    let v = this.h().view;
    put(aspects, v.0);
    put(advf, v.1);
    if !sink.is_null() {
        if v.2 != 0 {
            unsafe { crate::add_ref(v.2) };
        }
        put(sink, v.2);
    }
    S_OK
}

extern "stdcall" fn v_extent(this: &Face, aspect: u32, _l: i32, _ptd: usize, o: *mut [i32; 2]) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    // The picture's that Draw draws; a running server may say another
    // (Excel does), which IOleObject::GetExtent gives.
    match this.h().picture(aspect).map(|p| [p.w.abs(), p.h.abs()]) {
        Some(e) => {
            unsafe { *o = e };
            S_OK
        }
        None => o_get_extent(this, aspect, o),
    }
}

// ---- IDataObject ----

/// A caller's FORMATETC. Its cfFormat is 16 bits, and the two bytes after
/// it whatever was there (Word's are not zeros).
fn read_format(f: *const Format) -> Format {
    let mut f = unsafe { f.read_unaligned() };
    f.cf &= 0xffff;
    f
}

/// The picture a FORMATETC asks for.
fn wanted(h: &Handler, f: *const Format) -> Option<&Pres> {
    let f = read_format(f);
    h.pres.iter().find(|p| p.cf == f.cf && p.aspect == f.aspect && p.format().tymed & f.tymed != 0 && p.drawable())
}

extern "stdcall" fn d_get(this: &Face, f: *const Format, m: *mut Medium) -> u32 {
    if f.is_null() || m.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *m = Medium::NONE };
    let Some(p) = wanted(this.h(), f) else {
        // The picture's palette, for CF_PALETTE.
        let f = read_format(f);
        if f.cf == CF_PALETTE && f.tymed & TYMED_GDI != 0 {
            if let Some(b) = this.h().picture(f.aspect).and_then(Pres::palette) {
                unsafe { *m = Medium { tymed: TYMED_GDI, h: handle(CreatePalette(b.as_ptr())), unk: 0 } };
                return S_OK;
            }
        }
        let s = this.h().server.data;
        return if s != 0 { unsafe { call_method(s, 3, &[f.ptr(), m as usize]) } } else { DV_E_FORMATETC };
    };
    let Some((t, h)) = p.handle() else { return E_OUTOFMEMORY };
    unsafe { *m = Medium { tymed: t, h, unk: 0 } };
    S_OK
}

extern "stdcall" fn d_get_here(this: &Face, f: usize, m: usize) -> u32 {
    let s = this.h().server.data;
    if s != 0 { unsafe { call_method(s, 4, &[f, m]) } } else { DV_E_FORMATETC }
}

extern "stdcall" fn d_query(this: &Face, f: *const Format) -> u32 {
    if f.is_null() {
        return E_INVALIDARG;
    }
    let s = this.h().server.data;
    if wanted(this.h(), f).is_some() {
        S_OK
    } else if s != 0 {
        unsafe { call_method(s, 5, &[f as usize]) }
    } else {
        DV_E_FORMATETC
    }
}

extern "stdcall" fn d_canonical(_this: &Face, f: *const Format, o: *mut Format) -> u32 {
    if f.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        o.write_unaligned(f.read_unaligned());
        (*o).ptd = 0;
    }
    0x0004_0130 // DATA_S_SAMEFORMATETC
}

extern "stdcall" fn d_set(this: &Face, f: *const Format, m: *mut Medium, release: i32) -> u32 {
    let s = this.h().server.data;
    if s != 0 {
        return unsafe { call_method(s, 7, &[f as usize, m as usize, release as usize]) };
    }
    OLE_E_NOTRUNNING
}

extern "stdcall" fn d_enum(this: &Face, dir: u32, o: *mut usize) -> u32 {
    let s = this.h().server.data;
    if s != 0 {
        put(o, 0);
        return unsafe { call_method(s, 8, &[dir as usize, o as usize]) };
    }
    if dir != 1 {
        put(o, 0);
        return E_NOTIMPL;
    }
    put(o, new_enum(this.h().pres.iter().filter(|p| p.drawable()).map(Pres::format).collect(), 0))
}

extern "stdcall" fn d_advise(this: &Face, f: usize, advf: u32, sink: usize, conn: *mut u32) -> u32 {
    let h = this.h();
    if f == 0 || conn.is_null() {
        return E_INVALIDARG;
    }
    if h.data_advise == 0 {
        let r = unsafe { crate::ole2::CreateDataAdviseHolder(&mut h.data_advise) };
        if r != S_OK {
            return r;
        }
    }
    let me = &h.faces[4] as *const Face as usize;
    // (A running server gives the first data itself.)
    let here = if h.server.data != 0 { advf & !ADVF_PRIMEFIRST } else { advf };
    let r = unsafe { call_method(h.data_advise, 3, &[me, f, here as usize, sink, conn as usize]) };
    if r == S_OK {
        h.taps.push(Tap { conn: unsafe { *conn }, format: read_format(f as *const Format), advf, sink, there: 0 });
        h.tap(h.taps.len() - 1);
    }
    r
}

extern "stdcall" fn d_unadvise(this: &Face, conn: u32) -> u32 {
    let h = this.h();
    if let Some(k) = h.taps.iter().position(|t| t.conn == conn) {
        let t = h.taps.remove(k);
        if t.there != 0 && h.server.data != 0 {
            unsafe { call_method(h.server.data, 10, &[t.there as usize]) }; // DUnadvise
        }
    }
    let a = h.data_advise;
    if a == 0 { OLE_E_NOCONNECTION } else { unsafe { call_method(a, 4, &[conn as usize]) } }
}

extern "stdcall" fn d_enum_advise(this: &Face, o: *mut usize) -> u32 {
    put(o, 0);
    let a = this.h().data_advise;
    if a == 0 { OLE_E_ADVISENOTSUPPORTED } else { unsafe { call_method(a, 5, &[o as usize]) } }
}

// ---- IOleCache2 ----

/// Cache(format, advf, connection): a place for a picture; connections
/// are the pictures' numbers from 1.
extern "stdcall" fn c_cache(this: &Face, f: *const Format, advf: u32, conn: *mut u32) -> u32 {
    if f.is_null() {
        return E_INVALIDARG;
    }
    let f = read_format(f);
    let h = this.h();
    if let Some(k) = h.pres.iter().position(|p| p.cf == f.cf && p.aspect == f.aspect) {
        if !conn.is_null() {
            put(conn, k as u32 + 1);
        }
        return 0x0004_0170; // CACHE_S_SAMECACHE
    }
    h.pres.push(Pres { cf: f.cf, aspect: f.aspect, lindex: f.lindex, advf, w: 0, h: 0, data: Vec::new() });
    h.dirty = true;
    if !conn.is_null() {
        put(conn, h.pres.len() as u32);
    }
    h.watch(h.pres.len() - 1);
    S_OK
}

/// Uncache: the entry stays, empty (the others keep their numbers).
extern "stdcall" fn c_uncache(this: &Face, conn: u32) -> u32 {
    let h = this.h();
    match h.pres.get_mut((conn as usize).wrapping_sub(1)) {
        Some(p) => {
            p.cf = 0;
            p.data.clear();
            h.dirty = true;
            S_OK
        }
        None => OLE_E_NOCONNECTION,
    }
}

extern "stdcall" fn c_enum(_this: &Face, o: *mut usize) -> u32 {
    put(o, 0);
    E_NOTIMPL
}

extern "stdcall" fn c_init(this: &Face, data: usize) -> u32 {
    if data == 0 {
        return E_INVALIDARG;
    }
    let h = this.h();
    let mut any = false;
    for p in &mut h.pres {
        if let Some(mut n) = picture_of(data, p.cf, p.aspect) {
            n.advf = p.advf;
            n.lindex = p.lindex;
            *p = n;
            any = true;
        }
    }
    if h.pres.is_empty() {
        if let Some(p) = best_picture(data) {
            h.pres.push(p);
            any = true;
        }
    }
    h.dirty |= any;
    if any { S_OK } else { 0x8004_0170 } // CACHE_E_NOCACHE_UPDATED
}

extern "stdcall" fn c_set(this: &Face, f: *const Format, m: *mut Medium, release: i32) -> u32 {
    if f.is_null() || m.is_null() {
        return E_INVALIDARG;
    }
    let f = read_format(f);
    let h = this.h();
    let Some(n) = Pres::of_handle(f.cf, f.aspect, unsafe { (*m).h }) else { return DV_E_CLIPFORMAT };
    match h.pres.iter_mut().find(|p| p.cf == f.cf && p.aspect == f.aspect) {
        Some(p) => *p = n,
        None => h.pres.push(n),
    }
    h.dirty = true;
    if release != 0 {
        unsafe { ReleaseStgMedium(m) };
    }
    let (aspects, _, sink) = h.view;
    if sink != 0 && aspects & f.aspect != 0 {
        unsafe { call_method(sink, 4, &[f.aspect as usize, u32::MAX as usize]) }; // OnViewChange
    }
    S_OK
}

extern "stdcall" fn c_update(this: &Face, data: usize, _flags: u32, _res: usize) -> u32 {
    if data == 0 { S_OK } else { c_init(this, data) }
}

extern "stdcall" fn c_discard(this: &Face, _opts: u32) -> u32 {
    for p in &mut this.h().pres {
        p.data.clear();
    }
    S_OK
}

// ---- IRunnableObject ----

extern "stdcall" fn r_run(this: &Face, _bc: usize) -> u32 {
    busy(this, Handler::start)
}

extern "stdcall" fn r_running(this: &Face) -> u32 {
    (this.h().server.ole != 0) as u32
}

extern "stdcall" fn r_lock(_this: &Face, _lock: i32, _close: i32) -> u32 {
    S_OK
}

extern "stdcall" fn r_contained(_this: &Face, _c: i32) -> u32 {
    // (The server keeps its object for the references on it.)
    S_OK
}

// ---- IOleLink ----

extern "stdcall" fn l_set_options(this: &Face, o: u32) -> u32 {
    let h = this.h();
    let Some(l) = &mut h.link else { return OLE_E_NOTRUNNING };
    if o != OLEUPDATE_ALWAYS && o != OLEUPDATE_ONCALL {
        return E_INVALIDARG;
    }
    let was = core::mem::replace(&mut l.options, o);
    h.dirty = true;
    if o == OLEUPDATE_ALWAYS {
        l_bind_running(this);
        if was != o && h.server.ole != 0 && h.watched.is_empty() {
            for k in 0..h.pres.len() {
                h.watch(k);
            }
        }
    } else {
        let (data, conns) = (h.server.data, core::mem::take(&mut h.watched));
        for c in conns {
            unsafe { call_method(data, 10, &[c as usize]) }; // DUnadvise
        }
    }
    S_OK
}

extern "stdcall" fn l_get_options(this: &Face, o: *mut u32) -> u32 {
    put(o, this.h().link.as_ref().map_or(OLEUPDATE_ALWAYS, |l| l.options))
}

extern "stdcall" fn l_set_moniker(this: &Face, mk: usize, class: *const Guid) -> u32 {
    busy(this, |h| {
        h.unbind();
        let Some(l) = &mut h.link else { return OLE_E_NOTRUNNING };
        hold(&mut l.mk, mk);
        l.time = 0;
        if !class.is_null() {
            h.clsid = unsafe { *class };
        }
        h.dirty = true;
        if h.advise != 0 {
            unsafe { call_method(h.advise, 6, &[mk]) }; // SendOnRename
        }
        // As Windows does: a source that is open is bound to now.
        l_bind_running(this);
        S_OK
    })
}

extern "stdcall" fn l_get_moniker(this: &Face, o: *mut usize) -> u32 {
    let mk = this.h().link.as_ref().map_or(0, |l| l.mk);
    if mk == 0 {
        put(o, 0);
        return 0x8004_01e3; // MK_E_UNAVAILABLE
    }
    if !o.is_null() {
        unsafe { crate::add_ref(mk) };
    }
    put(o, mk)
}

extern "stdcall" fn l_set_name(this: &Face, name: *const u16) -> u32 {
    let (mut bc, mut eaten, mut mk) = (0usize, 0u32, 0usize);
    unsafe {
        crate::moniker::CreateBindCtx(0, &mut bc);
        let r = crate::moniker::MkParseDisplayName(bc, name, &mut eaten, &mut mk);
        crate::release(bc);
        if r != S_OK {
            return r;
        }
        let mut class = IID_IUNKNOWN;
        let known = crate::storage::GetClassFile(name, &mut class as *mut Guid as *mut u8) == S_OK;
        let r = l_set_moniker(this, mk, if known { &class } else { core::ptr::null() });
        crate::release(mk);
        r
    }
}

extern "stdcall" fn l_get_name(this: &Face, o: *mut usize) -> u32 {
    put(o, 0);
    let mk = this.h().link.as_ref().map_or(0, |l| l.mk);
    if mk == 0 {
        return 0x8004_01e3;
    }
    let mut bc = 0usize;
    unsafe {
        crate::moniker::CreateBindCtx(0, &mut bc);
        let r = call_method(mk, 20, &[bc, 0, o as usize]);
        crate::release(bc);
        r
    }
}

/// BindToSource(flags, bind context)
extern "stdcall" fn l_bind(this: &Face, _flags: u32, _bc: usize) -> u32 {
    busy(this, Handler::start)
}

/// BindIfRunning: only to a source that is open.
extern "stdcall" fn l_bind_running(this: &Face) -> u32 {
    busy(this, |h| {
        if h.server.ole != 0 {
            return S_OK;
        }
        let mk = h.link.as_ref().map_or(0, |l| l.mk);
        if mk == 0 || unsafe { call_method(mk, 15, &[0, 0, 0]) } != S_OK { 0x8000_4005 } else { h.start() }
    })
}

extern "stdcall" fn l_bound(this: &Face, o: *mut usize) -> u32 {
    put(o, 0);
    let s = this.h().server.ole;
    if s == 0 || o.is_null() {
        return 0x8000_4005;
    }
    unsafe { call_method(s, 0, &[&IID_IUNKNOWN as *const Guid as usize, o as usize]) }
}

extern "stdcall" fn l_unbind(this: &Face) -> u32 {
    busy(this, |h| {
        h.unbind();
        S_OK
    })
}

extern "stdcall" fn l_update(this: &Face, _bc: usize) -> u32 {
    busy(this, Handler::refresh)
}

thunk!(__hl_set_options, l_set_options, 2);
thunk!(__hl_get_options, l_get_options, 2);
thunk!(__hl_set_moniker, l_set_moniker, 3);
thunk!(__hl_get_moniker, l_get_moniker, 2);
thunk!(__hl_set_name, l_set_name, 2);
thunk!(__hl_get_name, l_get_name, 2);
thunk!(__hl_bind, l_bind, 3);
thunk!(__hl_bind_running, l_bind_running, 1);
thunk!(__hl_bound, l_bound, 2);
thunk!(__hl_unbind, l_unbind, 1);
thunk!(__hl_update, l_update, 2);
thunk!(__h_uq, u_query, 3);
thunk!(__h_ua, u_addref, 1);
thunk!(__h_ur, u_release, 1);
thunk!(__h_q, f_query, 3);
thunk!(__h_a, f_addref, 1);
thunk!(__h_r, f_release, 1);
thunk!(__ho_set_site, o_set_site, 2);
thunk!(__ho_get_site, o_get_site, 2);
thunk!(__ho_names, o_names, 3);
thunk!(__ho_close, o_close, 2);
thunk!(__ho_set_moniker, o_set_moniker, 3);
thunk!(__ho_get_moniker, o_get_moniker, 4);
thunk!(__ho_init_data, o_init_data, 4);
thunk!(__ho_clip_data, o_clip_data, 3);
thunk!(__ho_do_verb, o_do_verb, 7);
thunk!(__ho_enum_verbs, o_enum_verbs, 2);
thunk!(__ho_update, o_update, 1);
thunk!(__ho_up_to_date, o_up_to_date, 1);
thunk!(__hs_q, s_query, 3);
thunk!(__hs_a, s_addref, 1);
thunk!(__hs_r, s_release, 1);
thunk!(__hs_data, s_data, 3);
thunk!(__hs_view, s_view, 3);
thunk!(__hs_rename, s_rename, 2);
thunk!(__hs_save, s_save, 1);
thunk!(__hs_close, s_close, 1);
thunk!(__ho_user_class, o_user_class, 2);
thunk!(__ho_user_type, o_user_type, 3);
thunk!(__ho_set_extent, o_set_extent, 3);
thunk!(__ho_get_extent, o_get_extent, 3);
thunk!(__ho_advise, o_advise, 3);
thunk!(__ho_unadvise, o_unadvise, 2);
thunk!(__ho_enum_advise, o_enum_advise, 2);
thunk!(__ho_misc, o_misc, 3);
thunk!(__ho_color_scheme, o_color_scheme, 2);
thunk!(__hp_class, p_class, 2);
thunk!(__hp_dirty, p_dirty, 1);
thunk!(__hp_init_new, p_init_new, 2);
thunk!(__hp_load, p_load, 2);
thunk!(__hp_save, p_save, 3);
thunk!(__hp_completed, p_completed, 2);
thunk!(__hp_hands_off, p_hands_off, 1);
thunk!(__hv_draw, v_draw, 11);
thunk!(__hv_colors, v_colors, 7);
thunk!(__hv_freeze, v_freeze, 5);
thunk!(__hv_unfreeze, v_unfreeze, 2);
thunk!(__hv_set_advise, v_set_advise, 4);
thunk!(__hv_get_advise, v_get_advise, 4);
thunk!(__hv_extent, v_extent, 5);
thunk!(__hd_get, d_get, 3);
thunk!(__hd_get_here, d_get_here, 3);
thunk!(__hd_query, d_query, 2);
thunk!(__hd_canonical, d_canonical, 3);
thunk!(__hd_set, d_set, 4);
thunk!(__hd_enum, d_enum, 3);
thunk!(__hd_advise, d_advise, 5);
thunk!(__hd_unadvise, d_unadvise, 2);
thunk!(__hd_enum_advise, d_enum_advise, 2);
thunk!(__hc_cache, c_cache, 4);
thunk!(__hc_uncache, c_uncache, 2);
thunk!(__hc_enum, c_enum, 2);
thunk!(__hc_init, c_init, 2);
thunk!(__hc_set, c_set, 4);
thunk!(__hc_update, c_update, 4);
thunk!(__hc_discard, c_discard, 2);
thunk!(__hr_class, o_user_class, 2);
thunk!(__hr_run, r_run, 2);
thunk!(__hr_running, r_running, 1);
thunk!(__hr_lock, r_lock, 3);
thunk!(__hr_contained, r_contained, 2);

static S_VTBL: Vtbl<8> = Vtbl([__hs_q, __hs_a, __hs_r, __hs_data, __hs_view, __hs_rename, __hs_save, __hs_close]);
static U_VTBL: Vtbl<3> = Vtbl([__h_uq, __h_ua, __h_ur]);
static O_VTBL: Vtbl<24> = Vtbl([
    __h_q, __h_a, __h_r, __ho_set_site, __ho_get_site, __ho_names, __ho_close, __ho_set_moniker, __ho_get_moniker, __ho_init_data,
    __ho_clip_data, __ho_do_verb, __ho_enum_verbs, __ho_update, __ho_up_to_date, __ho_user_class, __ho_user_type, __ho_set_extent, __ho_get_extent,
    __ho_advise, __ho_unadvise, __ho_enum_advise, __ho_misc, __ho_color_scheme,
]);
static P_VTBL: Vtbl<10> = Vtbl([__h_q, __h_a, __h_r, __hp_class, __hp_dirty, __hp_init_new, __hp_load, __hp_save, __hp_completed, __hp_hands_off]);
static V_VTBL: Vtbl<10> = Vtbl([__h_q, __h_a, __h_r, __hv_draw, __hv_colors, __hv_freeze, __hv_unfreeze, __hv_set_advise, __hv_get_advise, __hv_extent]);
static D_VTBL: Vtbl<12> = Vtbl([
    __h_q, __h_a, __h_r, __hd_get, __hd_get_here, __hd_query, __hd_canonical, __hd_set, __hd_enum, __hd_advise, __hd_unadvise, __hd_enum_advise,
]);
static C_VTBL: Vtbl<10> = Vtbl([__h_q, __h_a, __h_r, __hc_cache, __hc_uncache, __hc_enum, __hc_init, __hc_set, __hc_update, __hc_discard]);
static L_VTBL: Vtbl<14> = Vtbl([
    __h_q, __h_a, __h_r, __hl_set_options, __hl_get_options, __hl_set_moniker, __hl_get_moniker, __hl_set_name, __hl_get_name, __hl_bind,
    __hl_bind_running, __hl_bound, __hl_unbind, __hl_update,
]);
static R_VTBL: Vtbl<8> = Vtbl([__h_q, __h_a, __h_r, __hr_class, __hr_run, __hr_running, __hr_lock, __hr_contained]);

// ---- Making one ----

/// OleCreateDefaultHandler(clsid, outer, iid, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateDefaultHandler(clsid: *const Guid, outer: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if clsid.is_null() || iid.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *o = 0;
        if outer != 0 && *iid != IID_IUNKNOWN {
            return 0x8004_0110; // CLASS_E_NOAGGREGATION
        }
        let unk = new(*clsid, outer);
        let r = call_method(unk, 0, &[iid as usize, o as usize]);
        crate::release(unk);
        r
    }
}

/// OleCreateEmbeddingHelper(clsid, outer, flags, factory, iid, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateEmbeddingHelper(clsid: *const Guid, outer: usize, _flags: u32, _cf: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { OleCreateDefaultHandler(clsid, outer, iid, o) }
}

/// CreateDataCache(outer, clsid, iid, ppv): the handler is its cache.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDataCache(outer: usize, clsid: *const Guid, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { OleCreateDefaultHandler(clsid, outer, iid, o) }
}

/// A data object's picture in a format.
fn picture_of(data: usize, cf: u32, aspect: u32) -> Option<Pres> {
    let t = match cf {
        CF_METAFILEPICT => TYMED_MFPICT,
        CF_ENHMETAFILE => TYMED_ENHMF,
        CF_DIB => TYMED_HGLOBAL,
        _ => return None,
    };
    let f = Format::new(cf, aspect, t);
    let mut m = Medium::NONE;
    if unsafe { call_method(data, 3, &[f.ptr(), m.ptr()]) } != S_OK {
        return None;
    }
    let p = Pres::of_handle(cf, aspect, m.h);
    unsafe { ReleaseStgMedium(&mut m) };
    p
}

fn best_picture(data: usize) -> Option<Pres> {
    [CF_METAFILEPICT, CF_ENHMETAFILE, CF_DIB].iter().find_map(|&cf| picture_of(data, cf, DVASPECT_CONTENT))
}

/// OleCreateStaticFromData(data, iid, renderopt, format, site, storage,
/// ppv): a picture of the data.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateStaticFromData(data: usize, iid: *const Guid, _opt: u32, f: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    if data == 0 || stg == 0 || iid.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let p = if f.is_null() { None } else { picture_of(data, unsafe { (*f).cf } & 0xffff, DVASPECT_CONTENT) };
    let Some(p) = p.or_else(|| best_picture(data)) else { return DV_E_FORMATETC };
    let clsid = if p.cf == CF_DIB { CLSID_STATIC_DIB } else { CLSID_STATIC_METAFILE };
    unsafe {
        crate::storage::WriteClassStg(stg, &clsid as *const Guid as *const u8);
        let r = write_stream(stg, &pres_name(0), &p.bytes());
        if r != S_OK {
            return r;
        }
        load(&clsid, iid, site, stg, o)
    }
}

/// The default handler for a new object in a storage (OleCreate): its
/// server runs; with `render`, a picture is cached (`fmt`: of a format,
/// or any).
pub unsafe fn create(clsid: &Guid, iid: *const Guid, render: u32, fmt: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    unsafe {
        let unk = new(*clsid, 0);
        let f = &*(unk as *const Face);
        hold(&mut f.h().site, site);
        p_init_new(f, stg);
        if render == 1 || render == 2 {
            let any = Format::new(0, DVASPECT_CONTENT, 0);
            c_cache(f, if render == 2 && !fmt.is_null() { fmt } else { &any }, ADVF_PRIMEFIRST, core::ptr::null_mut());
        }
        let mut r = r_run(f, 0);
        if r == S_OK {
            r = call_method(unk, 0, &[iid as usize, o as usize]);
        }
        crate::release(unk);
        r
    }
}

/// A linked object to a moniker in a storage (OleCreateLink). With
/// `render` it is bound for its picture; without, only when something
/// runs it.
pub unsafe fn create_link(mk: usize, class: Option<Guid>, iid: *const Guid, render: u32, fmt: *const Format, site: usize, stg: usize, o: *mut usize) -> u32 {
    unsafe {
        let unk = new(CLSID_STDOLELINK, 0);
        let f = &*(unk as *const Face);
        let h = f.h();
        hold(&mut h.site, site);
        crate::add_ref(mk);
        h.link = Some(Link { mk, options: OLEUPDATE_ALWAYS, time: 0 });
        // The source's class, if not given: a file's without binding.
        let mut n = 0usize;
        if let Some(c) = class {
            h.clsid = c;
        } else if l_get_name(f, &mut n) == S_OK {
            let mut class = IID_IUNKNOWN;
            if crate::storage::GetClassFile(n as *const u16, &mut class as *mut Guid as *mut u8) == S_OK {
                h.clsid = class;
            }
            crate::com::CoTaskMemFree(n as *mut u8);
        }
        p_init_new(f, stg);
        let mut r = S_OK;
        if render == 1 || render == 2 {
            let any = Format::new(0, DVASPECT_CONTENT, 0);
            c_cache(f, if render == 2 && !fmt.is_null() { fmt } else { &any }, ADVF_PRIMEFIRST, core::ptr::null_mut());
            r = r_run(f, 0);
        } else {
            // A source that is open is bound to now (Word lets go of a link
            // it finds not running, and never hears of changes).
            l_bind_running(f);
        }
        if r == S_OK {
            crate::storage::WriteClassStg(stg, &CLSID_STDOLELINK as *const Guid as *const u8);
            r = write_stream(stg, &name(1, "Ole"), &link::bytes(h.link.as_ref().unwrap(), &h.clsid));
        }
        if r == S_OK {
            r = call_method(unk, 0, &[iid as usize, o as usize]);
        }
        crate::release(unk);
        r
    }
}

/// The default handler on a storage that has an object of the class.
pub unsafe fn load(clsid: &Guid, iid: *const Guid, site: usize, stg: usize, o: *mut usize) -> u32 {
    unsafe {
        let unk = new(*clsid, 0);
        let h = &*(unk as *const Face);
        hold(&mut h.h().site, site);
        let mut r = p_load(h, stg);
        if r == S_OK {
            // (As Windows' OleLoad.)
            if h.h().link.is_some() && site != 0 {
                l_bind_running(h);
            }
            r = call_method(unk, 0, &[iid as usize, o as usize]);
        }
        crate::release(unk);
        r
    }
}

// ---- OLE 1 ----

/// An OLESTREAM: its table has Get and Put.
struct Stream(usize);

impl Stream {
    fn call(&self, k: usize, p: usize, n: usize) -> u32 {
        unsafe {
            let tbl = *(self.0 as *const *const usize);
            crate::invoke::call_stdcall(*tbl.add(k), &[self.0, p, n]).0 as u32
        }
    }

    fn get(&self, n: usize) -> Option<Vec<u8>> {
        // (A length from a damaged stream.)
        if n > 0x1000_0000 {
            return None;
        }
        let mut b = alloc::vec![0u8; n];
        // Large objects come in pieces (Access' stream has 32 KB limits
        // from Windows 3.1 days).
        for c in b.chunks_mut(0x7ff0) {
            if self.call(0, c.as_mut_ptr() as usize, c.len()) != c.len() as u32 {
                return None;
            }
        }
        Some(b)
    }

    fn u32(&self) -> Option<u32> {
        rd(&self.get(4)?, 0)
    }

    /// A counted string, without its NUL.
    fn str(&self) -> Option<Vec<u8>> {
        let n = self.u32()? as usize;
        let mut s = if n > 0x1_0000 { return None } else { self.get(n)? };
        if let Some(z) = s.iter().position(|&c| c == 0) {
            s.truncate(z);
        }
        Some(s)
    }

    fn put(&self, b: &[u8]) -> bool {
        b.chunks(0x7ff0).all(|c| self.call(1, c.as_ptr() as usize, c.len()) == c.len() as u32)
    }
}

/// OLE 1's picture: its class and what follows.
fn ole1_picture(s: &Stream, class: &[u8]) -> Option<Option<Pres>> {
    let (w, h) = (s.u32()? as i32, s.u32()? as i32);
    let n = s.u32()? as usize;
    let b = s.get(n)?;
    Some(match class {
        // A 16-bit METAFILEPICT, then the metafile.
        b"METAFILEPICT" if b.len() > 8 => Some(Pres {
            cf: CF_METAFILEPICT,
            aspect: DVASPECT_CONTENT,
            lindex: u32::MAX,
            advf: 0,
            w: w.abs(),
            h: h.abs(),
            data: b[8..].to_vec(),
        }),
        b"DIB" => Pres::dib(&b).map(|mut p| {
            if w != 0 && h != 0 {
                (p.w, p.h) = (w.abs(), h.abs());
            }
            p
        }),
        _ => {
            if crate::tracing() {
                crate::trace(format_args!("OLE 1 picture of class {:?}: not used", alloc::string::String::from_utf8_lossy(class)));
            }
            None
        }
    })
}

/// The class of an OLE 1 class name.
fn ole1_class(n: &[u8]) -> Guid {
    let w: Vec<u16> = n.iter().map(|&c| c as u16).chain([0]).collect();
    let mut g = CLSID_OLE1;
    if unsafe { crate::com::CLSIDFromProgID(w.as_ptr(), &mut g) } == S_OK {
        return g;
    }
    match n {
        b"PBrush" | b"Paint.Picture" => CLSID_PBRUSH,
        b"Package" => CLSID_PACKAGE,
        _ => CLSID_OLE1,
    }
}

/// OleConvertOLESTREAMToIStorage(stream, storage, target device)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleConvertOLESTREAMToIStorage(stm: usize, stg: usize, _ptd: usize) -> u32 {
    if stm == 0 || stg == 0 {
        return E_INVALIDARG;
    }
    let r = match from_ole1(&Stream(stm), stg) {
        Ok(()) => S_OK,
        Err(r) => r,
    };
    if crate::tracing() {
        crate::trace(format_args!("OleConvertOLESTREAMToIStorage: {r:#x}"));
    }
    r
}

fn from_ole1(s: &Stream, stg: usize) -> Result<(), u32> {
    const GET: u32 = CONVERT10_E_OLESTREAM_GET;
    let _version = s.u32().ok_or(GET)?;
    let kind = s.u32().ok_or(GET)?;
    let class = s.str().ok_or(GET)?;
    let ok = |r: u32| if r == S_OK { Ok(()) } else { Err(r) };
    let (clsid, pres) = match kind {
        // FMTID_EMBED
        2 => {
            s.str().ok_or(GET)?; // topic
            s.str().ok_or(GET)?; // item
            let n = s.u32().ok_or(GET)? as usize;
            let native = s.get(n).ok_or(GET)?;
            // Its picture (an object may end without one).
            let mut pres = None;
            if s.u32().is_some() && s.u32() == Some(5) {
                let c = s.str().ok_or(GET)?;
                pres = ole1_picture(s, &c).ok_or(GET)?;
            }
            if crate::tracing() {
                crate::trace(format_args!("OLE 1 object {:?}: {n} bytes, picture {:?}", alloc::string::String::from_utf8_lossy(&class), pres.as_ref().map(|p| (p.cf, p.w, p.h, p.data.len()))));
            }
            if native.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
                // An OLE 2 object kept for OLE 1: its whole storage.
                let (lb, from) = memory_storage(Some(&native)).ok_or(E_OUTOFMEMORY)?;
                let r = unsafe { call_method(from, 7, &[0, 0, 0, stg]) };
                unsafe {
                    crate::release(from);
                    crate::release(lb);
                }
                ok(r)?;
                if read_stream(stg, &pres_name(0)).is_none() {
                    if let Some(p) = pres {
                        ok(write_stream(stg, &pres_name(0), &p.bytes()))?;
                    }
                }
                return Ok(());
            }
            // Paintbrush's data is a .BMP file, which does for a picture.
            if pres.is_none() && native.starts_with(b"BM") {
                pres = native.get(14..).and_then(Pres::dib);
            }
            let mut b = (native.len() as u32).to_le_bytes().to_vec();
            b.extend_from_slice(&native);
            ok(write_stream(stg, &name(1, "Ole10Native"), &b))?;
            (ole1_class(&class), pres)
        }
        // FMTID_STATIC: the class is the picture's.
        3 => {
            let p = ole1_picture(s, &class).ok_or(GET)?.ok_or(CONVERT10_E_OLESTREAM_FMT)?;
            (if p.cf == CF_DIB { CLSID_STATIC_DIB } else { CLSID_STATIC_METAFILE }, Some(p))
        }
        // (1, a link: no link objects.)
        _ => return Err(CONVERT10_E_OLESTREAM_FMT),
    };
    ok(unsafe { crate::storage::WriteClassStg(stg, &clsid as *const Guid as *const u8) })?;
    let w: Vec<u16> = class.iter().map(|&c| c as u16).chain([0]).collect();
    let cf = match &pres {
        Some(p) if kind == 3 => p.cf,
        _ => {
            let z: Vec<u8> = class.iter().copied().chain([0]).collect();
            unsafe { RegisterClipboardFormatA(z.as_ptr()) }
        }
    };
    ok(unsafe { crate::storage::WriteFmtUserTypeStg(stg, cf, w.as_ptr()) })?;
    match pres {
        Some(p) => ok(write_stream(stg, &pres_name(0), &p.bytes())),
        None => Ok(()),
    }
}

/// OleConvertIStorageToOLESTREAM(storage, stream)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleConvertIStorageToOLESTREAM(stg: usize, stm: usize) -> u32 {
    if stm == 0 || stg == 0 {
        return E_INVALIDARG;
    }
    let r = to_ole1(stg).map_or_else(|r| r, |b| if Stream(stm).put(&b) { S_OK } else { CONVERT10_E_OLESTREAM_PUT });
    if crate::tracing() {
        crate::trace(format_args!("OleConvertIStorageToOLESTREAM: {r:#x}"));
    }
    r
}

fn to_ole1(stg: usize) -> Result<Vec<u8>, u32> {
    let mut clsid = IID_IUNKNOWN;
    if unsafe { crate::storage::ReadClassStg(stg, &mut clsid as *mut Guid as *mut u8) } != S_OK {
        return Err(CONVERT10_E_STG_FMT);
    }
    let pres = load_pres(stg).into_iter().find(|p| p.aspect == DVASPECT_CONTENT && matches!(p.cf, CF_METAFILEPICT | CF_DIB) && p.drawable());
    let mut v = Vec::new();
    let word = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    let text = |v: &mut Vec<u8>, s: &[u8]| {
        word(v, if s.is_empty() { 0 } else { s.len() as u32 + 1 });
        if !s.is_empty() {
            v.extend_from_slice(s);
            v.push(0);
        }
    };
    let picture = |v: &mut Vec<u8>, p: &Pres| {
        text(v, if p.cf == CF_DIB { b"DIB" } else { b"METAFILEPICT" });
        word(v, p.w.unsigned_abs());
        word(v, p.h.unsigned_abs().wrapping_neg());
        if p.cf == CF_DIB {
            word(v, p.data.len() as u32);
        } else {
            word(v, p.data.len() as u32 + 8);
            for x in [8, p.w.abs(), p.h.abs(), 0] {
                v.extend_from_slice(&(x as u16).to_le_bytes());
            }
        }
        v.extend_from_slice(&p.data);
    };
    word(&mut v, 0x501);
    if clsid == CLSID_STATIC_METAFILE || clsid == CLSID_STATIC_DIB {
        word(&mut v, 3);
        picture(&mut v, &pres.ok_or(CONVERT10_E_STG_FMT)?);
        return Ok(v);
    }
    word(&mut v, 2);
    let class: Vec<u8> = match clsid {
        g if g == CLSID_PBRUSH => b"PBrush".to_vec(),
        g if g == CLSID_PACKAGE => b"Package".to_vec(),
        _ => {
            let mut p = 0usize;
            let r = unsafe { crate::com::ProgIDFromCLSID(&clsid, &mut p as *mut usize as _) };
            if r == S_OK && p != 0 {
                let s = unsafe { crate::wstr(p as *const u16) }.iter().map(|&c| c as u8).collect();
                crate::com::CoTaskMemFree(p as *mut u8);
                s
            } else {
                user_type(stg)
            }
        }
    };
    text(&mut v, &class);
    text(&mut v, b"");
    text(&mut v, b"");
    match read_stream(stg, &name(1, "Ole10Native")) {
        Some(n) if n.len() >= 4 => v.extend_from_slice(&n),
        _ => {
            let (lb, to) = memory_storage(None).ok_or(E_OUTOFMEMORY)?;
            let mut g = 0usize;
            let b = unsafe {
                let r = call_method(stg, 7, &[0, 0, 0, to]);
                call_method(to, 9, &[0]);
                crate::release(to);
                crate::ole2::GetHGlobalFromILockBytes(lb, &mut g);
                let b = if r == S_OK && g != 0 { block_bytes(g) } else { Vec::new() };
                crate::release(lb);
                b
            };
            if b.is_empty() {
                return Err(CONVERT10_E_STG_FMT);
            }
            word(&mut v, b.len() as u32);
            v.extend_from_slice(&b);
        }
    }
    word(&mut v, 0x501);
    match pres {
        Some(p) => {
            word(&mut v, 5);
            picture(&mut v, &p);
        }
        None => word(&mut v, 0),
    }
    Ok(v)
}

/// The class name in a storage's CompObj stream.
fn user_type(stg: usize) -> Vec<u8> {
    let mut p = 0usize;
    if unsafe { crate::storage::ReadFmtUserTypeStg(stg, core::ptr::null_mut(), &mut p) } != S_OK || p == 0 {
        return Vec::new();
    }
    let s = unsafe { crate::wstr(p as *const u16) }.iter().map(|&c| c as u8).collect();
    crate::com::CoTaskMemFree(p as *mut u8);
    s
}
