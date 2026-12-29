//! Writing MSFT type libraries (ICreateTypeLib2::SaveAllChanges): the
//! layout msft.rs reads, as Wine documents it (dlls/oleaut32/typelib.h)
//! and widl writes it. A header, the type infos' offsets, a directory of
//! 15 segments, the segments, then each type's member records.

use alloc::vec::Vec;

use crate::com::Guid;
use crate::typelib::*;
use crate::{E_OUTOFMEMORY, PTR, S_OK};

const STG_E_WRITEFAULT: u32 = 0x8003_001d;
const STG_E_ACCESSDENIED: u32 = 0x8003_0005;

/// A segment being built.
#[derive(Default)]
struct Seg(Vec<u8>);

impl Seg {
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn pad(&mut self, fill: u8) {
        while self.0.len() % 4 != 0 {
            self.0.push(fill);
        }
    }
    fn at(&self) -> i32 {
        self.0.len() as i32
    }
}

struct W<'a> {
    /// The size of pointers in the file.
    ptr: usize,
    lib: &'a TypeLib,
    impinfo: Seg,
    impfiles: Seg,
    reftab: Seg,
    guidtab: Seg,
    nametab: Seg,
    strtab: Seg,
    typdesc: Seg,
    arraydesc: Seg,
    custdata: Seg,
    names: Vec<(Vec<u16>, i32)>,
    strings: Vec<(Vec<u16>, i32)>,
    guids: Vec<(Guid, i32)>,
    /// MSFT HREFTYPEs of `lib.refs`' entries (impinfo offsets | 1).
    ref_offs: Vec<i32>,
}

fn bytes(s: &[u16]) -> Vec<u8> {
    s.iter().map(|&c| if c < 0x100 { c as u8 } else { b'?' }).collect()
}

impl W<'_> {
    fn guid(&mut self, g: &Guid, href: i32) -> i32 {
        if let Some(&(_, o)) = self.guids.iter().find(|e| e.0 == *g) {
            return o;
        }
        let o = self.guidtab.at();
        self.guidtab.0.extend_from_slice(&g.to_bytes());
        self.guidtab.i32(href);
        self.guidtab.i32(-1);
        self.guids.push((*g, o));
        o
    }

    fn name(&mut self, s: &[u16], href: i32) -> i32 {
        if s.is_empty() {
            return -1;
        }
        if let Some(&(_, o)) = self.names.iter().find(|e| e.0 == s) {
            return o;
        }
        let o = self.nametab.at();
        let b = bytes(s);
        let n = b.len().min(255);
        let hash = lhash(&b[..n]);
        self.nametab.i32(href);
        self.nametab.i32(-1);
        self.nametab.i32(n as i32 | ((hash & 0xffff) as i32) << 16);
        self.nametab.0.extend_from_slice(&b[..n]);
        self.nametab.pad(0x57);
        self.names.push((s.to_vec(), o));
        o
    }

    fn string(&mut self, s: &[u16]) -> i32 {
        if s.is_empty() {
            return -1;
        }
        if let Some(&(_, o)) = self.strings.iter().find(|e| e.0 == s) {
            return o;
        }
        let o = self.strtab.at();
        let b = bytes(s);
        let n = b.len().min(0x7fff);
        self.strtab.i16(n as i16);
        self.strtab.0.extend_from_slice(&b[..n]);
        // (At least 8 bytes, as Wine writes them.)
        while self.strtab.0.len() < o as usize + 8 {
            self.strtab.0.push(0x57);
        }
        self.strtab.pad(0x57);
        self.strings.push((s.to_vec(), o));
        o
    }

    /// A model HREFTYPE as an MSFT one.
    fn href(&self, h: u32) -> i32 {
        if h == u32::MAX {
            return -1;
        }
        if h & HREF_EXTERNAL != 0 && h & 1 == 1 {
            return self.ref_offs.get(((h & !HREF_EXTERNAL) >> 2) as usize).copied().unwrap_or(-1);
        }
        ((h >> 2) * 100) as i32
    }

    /// A type: base types in the value itself, others in the type
    /// description table.
    fn tdesc(&mut self, t: &TDesc) -> i32 {
        let enc = |s: &mut Self, inner: &TDesc| -> i32 {
            match inner {
                TDesc::Vt(v) => (0x8000_0000u32 | (*v as u32) << 16 | *v as u32) as i32,
                _ => s.tdesc(inner),
            }
        };
        let (first, second) = match t {
            TDesc::Vt(v) => return (0x8000_0000u32 | (*v as u32) << 16 | *v as u32) as i32,
            TDesc::Ptr(i) => (0x7fff_0000 | VT_PTR as i32, enc(self, i)),
            TDesc::SafeArray(i) => (0x7fff_0000 | VT_SAFEARRAY as i32, enc(self, i)),
            TDesc::User(h) => (0x7fff_0000 | VT_USERDEFINED as i32, self.href(*h)),
            TDesc::CArray(e, b) => {
                let elem = enc(self, e);
                let o = self.arraydesc.at();
                self.arraydesc.i32(elem);
                self.arraydesc.i16(b.len() as i16);
                self.arraydesc.i16(0);
                for &(n, lo) in b {
                    self.arraydesc.i32(n as i32);
                    self.arraydesc.i32(lo);
                }
                (0x7fff_0000 | VT_CARRAY as i32, o)
            }
        };
        // The same description again: the same entry.
        let d = &self.typdesc.0;
        let mut k = 0;
        while k + 8 <= d.len() {
            let a = i32::from_le_bytes([d[k], d[k + 1], d[k + 2], d[k + 3]]);
            let b = i32::from_le_bytes([d[k + 4], d[k + 5], d[k + 6], d[k + 7]]);
            if a == first && b == second {
                return k as i32;
            }
            k += 8;
        }
        let o = self.typdesc.at();
        self.typdesc.i32(first);
        self.typdesc.i32(second);
        o
    }

    /// A constant: small non-negative integers in the value itself,
    /// others in the custom data segment.
    fn value(&mut self, v: &Value) -> i32 {
        let o = self.custdata.at();
        match v {
            Value::Int(n, vt) => {
                if (0..0x400_0000).contains(n) && matches!(vt, 2 | 3 | 11 | 16 | 17 | 18 | 19 | 22 | 23) {
                    return (0x8000_0000u32 | (*vt as u32) << 26 | *n as u32) as i32;
                }
                self.custdata.i16(*vt as i16);
                match vt {
                    2 | 11 | 18 => self.custdata.i16(*n as i16),
                    16 | 17 => self.custdata.0.push(*n as u8),
                    _ => self.custdata.i32(*n),
                }
            }
            Value::Real(r, vt) => {
                self.custdata.i16(*vt as i16);
                if *vt == 4 {
                    self.custdata.i32((*r as f32).to_bits() as i32);
                } else {
                    self.custdata.0.extend_from_slice(&r.to_bits().to_le_bytes());
                }
            }
            Value::Str(s) => {
                let b = bytes(s);
                self.custdata.i16(8);
                self.custdata.i32(b.len() as i32);
                self.custdata.0.extend_from_slice(&b);
            }
        }
        self.custdata.pad(0x57);
        o
    }

    /// A type's member records (functions, then variables), then their
    /// IDs, names and offsets.
    fn members(&mut self, info: &Info, href: i32) -> Vec<u8> {
        let mut recs = Seg::default();
        let mut offs = Vec::new();
        for (k, f) in info.funcs.iter().enumerate() {
            offs.push(recs.at());
            let defaults = f.params.iter().any(|p| p.default.is_some());
            let n = f.params.len();
            let reclen = 32 + if defaults { 4 * n } else { 0 } + 12 * n;
            recs.i32(reclen as i32 | (k as i32) << 16);
            let ret = self.tdesc(&f.ret);
            recs.i32(ret);
            recs.i32(f.flags as i32);
            recs.i16((f.ovft as usize / PTR * self.ptr) as i16);
            // The size of the FUNCDESC that OLEAUT32 rebuilds from this
            // record (it allocates that much): the FUNCDESC, an ELEMDESC a
            // parameter, its type descriptions and default values.
            let size = 0x34 + 0x10 * n + desc_extra(&f.ret) + f.params.iter().map(|p| desc_extra(&p.ty) + if p.default.is_some() { 0x18 } else { 0 }).sum::<usize>();
            recs.i16(size as i16);
            let fk = (f.funckind & 7) | (f.invkind & 0xf) << 3 | (f.callconv & 0xf) << 8 | if defaults { 0x1000 } else { 0 };
            recs.i32(fk as i32);
            recs.i16(n as i16);
            recs.i16(f.nopt);
            recs.i32(f.helpctx as i32);
            let doc = self.string(&f.doc);
            recs.i32(doc);
            if defaults {
                for p in &f.params {
                    let d = match &p.default {
                        Some(v) => self.value(v),
                        None => -1,
                    };
                    recs.i32(d);
                }
            }
            for p in &f.params {
                let t = self.tdesc(&p.ty);
                recs.i32(t);
                let nm = self.name(&p.name, -1);
                recs.i32(nm);
                recs.i32(p.flags as i32);
            }
        }
        for (k, v) in info.vars.iter().enumerate() {
            offs.push(recs.at());
            recs.i32(28 | (k as i32) << 16);
            let t = self.tdesc(&v.ty);
            recs.i32(t);
            recs.i32(v.flags as i32);
            recs.i16(v.kind as i16);
            // The VARDESC's size with its type description and value.
            let size = 0x24 + desc_extra(&v.ty) + if v.kind == VAR_CONST { 0x10 } else { 0 };
            recs.i16(size as i16);
            let val = match (&v.value, v.kind) {
                (Some(val), VAR_CONST) => self.value(val),
                _ => v.oinst as i32,
            };
            recs.i32(val);
            recs.i32(v.helpctx as i32);
            let doc = self.string(&v.doc);
            recs.i32(doc);
        }
        let mut out = Seg::default();
        out.i32(recs.at());
        out.0.extend_from_slice(&recs.0);
        for f in &info.funcs {
            out.i32(f.memid);
        }
        for v in &info.vars {
            out.i32(v.memid);
        }
        // A property's accessors share a name entry: every function names
        // itself (the reader takes the name as it finds it).
        for f in &info.funcs {
            let nm = self.name(&f.name, href);
            out.i32(nm);
        }
        for v in &info.vars {
            let nm = self.name(&v.name, href);
            out.i32(nm);
        }
        for o in offs {
            out.i32(o);
        }
        out.0
    }
}

/// LHashValOfNameSys's hash of a name (for the name table's entries).
fn lhash(b: &[u8]) -> u32 {
    let mut w: Vec<u16> = b.iter().map(|&c| c as u16).collect();
    w.push(0);
    unsafe { crate::typelib::LHashValOfNameSys(1, 0, w.as_ptr()) }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, buf: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetSystemDirectoryW"]
    fn GetSystemDirectoryW(buf: *mut u16, n: u32) -> u32;
}

/// An interface's MSFT datatype2: the functions it inherits << 16 and its
/// depth below IUnknown. A base in this library is followed; one in
/// another counts as one level, its functions from the vtable's size.
fn inheritance(lib: &TypeLib, t: usize) -> i32 {
    let mut depth = 0;
    let mut cur = t;
    loop {
        let Some(&(h, _)) = lib.infos[cur].impls.first() else { break };
        depth += 1;
        let i = (h >> 2) as usize;
        if h & 3 != 0 || h & HREF_EXTERNAL != 0 || i >= lib.infos.len() || i == cur || depth > 16 {
            break;
        }
        cur = i;
    }
    let info = &lib.infos[t];
    let inherited = if info.impls.is_empty() { 0 } else { (info.vft as usize / PTR).saturating_sub(info.funcs.len()) };
    (inherited as i32) << 16 | depth
}

/// The bytes a type description needs beyond the TYPEDESC it is in: a
/// pointer's or safe array's TYPEDESC (8), a C array's ARRAYDESC (its
/// element's TYPEDESC, the dimension count and a SAFEARRAYBOUND each).
fn desc_extra(t: &TDesc) -> usize {
    match t {
        TDesc::Vt(_) | TDesc::User(_) => 0,
        TDesc::Ptr(i) | TDesc::SafeArray(i) => 8 + desc_extra(i),
        TDesc::CArray(i, dims) => 12 + 8 * dims.len() + desc_extra(i),
    }
}

/// The bytes of a library's MSFT file.
pub fn build(lib: &TypeLib) -> Vec<u8> {
    let mut w = W {
        ptr: crate::create::file_ptr(lib.syskind),
        lib,
        impinfo: Seg::default(),
        impfiles: Seg::default(),
        reftab: Seg::default(),
        guidtab: Seg::default(),
        nametab: Seg::default(),
        strtab: Seg::default(),
        typdesc: Seg::default(),
        arraydesc: Seg::default(),
        custdata: Seg::default(),
        names: Vec::new(),
        strings: Vec::new(),
        guids: Vec::new(),
        ref_offs: Vec::new(),
    };
    let lib = w.lib;
    let libguid = w.guid(&lib.guid, -2);

    // Imported libraries and the references into them.
    let mut file_offs = Vec::new();
    for (k, imp) in lib.imports.iter().enumerate() {
        let o = w.impfiles.at();
        file_offs.push(o);
        let g = w.guid(&imp.guid, -1);
        let path = lib.import_paths.get(k).cloned().unwrap_or_default();
        let file = path.rsplit(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16).next().unwrap_or(&[]);
        let file = if file.is_empty() || imp.guid == crate::com::LIBID_STDOLE {
            "stdole2.tlb".encode_utf16().collect()
        } else {
            file.to_vec()
        };
        let b = bytes(&file);
        w.impfiles.i32(g);
        w.impfiles.i32(imp.lcid as i32);
        w.impfiles.i16(imp.major as i16);
        w.impfiles.i16(imp.minor as i16);
        w.impfiles.i16((b.len() << 2) as i16);
        w.impfiles.0.extend_from_slice(&b);
        w.impfiles.pad(0x57);
    }
    for r in &lib.refs {
        let o = w.impinfo.at();
        w.ref_offs.push(o | 1);
        let file = file_offs.get(r.import).copied().unwrap_or(0);
        match r.guid {
            Some(g) => {
                let go = w.guid(&g, o | 1);
                w.impinfo.i32(0x1_0000);
                w.impinfo.i32(file);
                w.impinfo.i32(go);
            }
            None => {
                w.impinfo.i32(0);
                w.impinfo.i32(file);
                w.impinfo.i32(r.index as i32);
            }
        }
    }

    // The type infos (100 bytes each) and their members.
    let n = lib.infos.len();
    let mut typeinfos = Seg::default();
    let mut members: Vec<Vec<u8>> = Vec::new();
    for (t, info) in lib.infos.iter().enumerate() {
        let href = (t * 100) as i32;
        let mem = if info.funcs.is_empty() && info.vars.is_empty() { Vec::new() } else { w.members(info, href) };
        let guid = if info.guid == Guid::NULL { -1 } else { w.guid(&info.guid, href) };
        let name = w.name(&info.name, href);
        let doc = w.string(&info.doc);
        let (nimpl, dt1) = match info.kind {
            TKIND_ALIAS => (0, info.alias.as_ref().map_or(-1, |a| w.tdesc(a))),
            TKIND_MODULE => (0, w.string(&info.dll)),
            TKIND_COCLASS => {
                let mut first = -1;
                let mut prev: Option<usize> = None;
                for &(h, flags) in &info.impls {
                    let o = w.reftab.at();
                    if let Some(p) = prev {
                        w.reftab.0[p + 12..p + 16].copy_from_slice(&o.to_le_bytes());
                    } else {
                        first = o;
                    }
                    let mh = w.href(h);
                    w.reftab.i32(mh);
                    w.reftab.i32(flags);
                    w.reftab.i32(-1);
                    w.reftab.i32(-1);
                    prev = Some(o as usize);
                }
                (info.impls.len(), first)
            }
            TKIND_DISPATCH => {
                if info.dual() {
                    (1, info.impls.first().map_or(-1, |&(h, _)| w.href(h)))
                } else {
                    (1, -1)
                }
            }
            _ => (info.impls.len().min(1), info.impls.first().map_or(-1, |&(h, _)| w.href(h))),
        };
        let mut f = [0i32; 25];
        // As Microsoft's OLEAUT32 reads it: the kind, the alignment twice
        // and the type's index; res2 and res3 sizes OLEAUT32 allocates
        // for the members (0 with none), res4 3, res5 0. res3 is exact as
        // stdole2.tlb has it (0x38 a function and 0x10 a parameter, 0x2c
        // a variable); res2 is at least the member block's size.
        let align = if info.align == 0 { 4 } else { info.align as i32 & 0x1f };
        f[0] = (info.kind & 0xf) as i32 | 0x20 | align << 11 | align << 6 | (t as i32) << 16;
        f[1] = -1; // the members' offset: filled in below
        let nparams: usize = info.funcs.iter().map(|f| f.params.len()).sum();
        let res3 = 0x38 * info.funcs.len() + 0x10 * nparams + 0x2c * info.vars.len();
        f[2] = if mem.is_empty() { 0 } else { ((2 * mem.len() + res3 + 0x3f) & !0x3f) as i32 };
        f[3] = res3 as i32;
        f[4] = 3;
        f[5] = 0;
        f[6] = (info.funcs.len() as i32 & 0xffff) | (info.vars.len() as i32) << 16;
        f[7] = 0;
        f[8] = 0;
        f[9] = 0;
        f[10] = 0;
        f[11] = guid;
        // A dispinterface is dispatchable (TYPEFLAG_FDISPATCHABLE), as
        // Microsoft's compiler marks it.
        f[12] = info.flags as i32 | if info.kind == TKIND_DISPATCH { 0x1000 } else { 0 };
        f[13] = name;
        f[14] = info.major as i32 | (info.minor as i32) << 16;
        f[15] = doc;
        f[16] = 0;
        f[17] = info.helpctx as i32;
        f[18] = -1;
        // A (not dual) dispinterface's vtable size is 4 bytes a method, as
        // Microsoft's files have it (OLEAUT32 reports IDispatch's 28).
        let vft = if info.kind == TKIND_DISPATCH && info.flags & 0x40 == 0 { (w.ptr * info.funcs.len()) as i32 } else { (info.vft as usize / PTR * w.ptr) as i32 };
        f[19] = (nimpl as i32 & 0xffff) | vft << 16;
        // An interface's instance is its vtable pointer.
        let iface = matches!(info.kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS);
        f[20] = if iface { w.ptr as i32 } else { info.size as i32 };
        f[21] = dt1;
        // An interface's inheritance: the functions it inherits (16-31)
        // and how deep it is (0-15).
        f[22] = if info.kind == TKIND_INTERFACE { inheritance(lib, t) } else { 0 };
        f[23] = 0;
        f[24] = -1;
        for v in f {
            typeinfos.i32(v);
        }
        members.push(mem);
    }

    let dispatch = if lib.dispatch == u32::MAX { -1 } else { w.href(lib.dispatch) };
    let libname = w.name(&lib.name, -2);
    let libdoc = w.string(&lib.doc);
    let helpfile = w.string(&lib.helpfile);

    // Layout: header, offsets, segment directory, segments, members.
    let header_len = 0x54 + 4 * n;
    let segdir_len = 15 * 16;
    let guidhash = alloc::vec![0xffu8; 0x80];
    let namehash = alloc::vec![0xffu8; 0x200];
    let segs: [&[u8]; 15] = [
        &typeinfos.0,
        &w.impinfo.0,
        &w.impfiles.0,
        &w.reftab.0,
        &guidhash,
        &w.guidtab.0,
        &namehash,
        &w.nametab.0,
        &w.strtab.0,
        &w.typdesc.0,
        &w.arraydesc.0,
        &w.custdata.0,
        &[],
        &[],
        &[],
    ];
    let mut out = Seg::default();
    let mut dir = Seg::default();
    let mut at = header_len + segdir_len;
    for s in segs {
        if s.is_empty() {
            dir.i32(-1);
            dir.i32(0);
        } else {
            dir.i32(at as i32);
            dir.i32(s.len() as i32);
            at += s.len();
        }
        dir.i32(-1);
        dir.i32(0x0f);
    }
    // Member data follows the segments; patch each type's offset.
    let mut mem_at = at;
    let mut ti = typeinfos.0.clone();
    for (t, m) in members.iter().enumerate() {
        if !m.is_empty() {
            ti[t * 100 + 4..t * 100 + 8].copy_from_slice(&(mem_at as i32).to_le_bytes());
            mem_at += m.len();
        }
    }

    out.0.extend_from_slice(b"MSFT");
    out.i32(0x0001_0002);
    out.i32(libguid);
    out.i32(lib.lcid as i32);
    out.i32(lib.lcid as i32); // (the one it declares)
    // varflags: the system kind, and 0x40, which tells OLEAUT32 the type
    // infos are in this format (without it Microsoft's converts each as
    // an older one's, losing their members).
    out.i32((lib.syskind & 0xf) as i32 | 0x40);
    out.i32(lib.major as i32 | (lib.minor as i32) << 16);
    out.i32(lib.flags as i32);
    out.i32(n as i32);
    out.i32(libdoc);
    out.i32(0); // help string context
    out.i32(lib.helpctx as i32);
    out.i32(w.names.len() as i32);
    out.i32(w.names.iter().map(|e| e.0.len() as i32).sum());
    out.i32(libname);
    out.i32(helpfile);
    out.i32(-1); // custom data
    out.i32(0x20);
    out.i32(0x80);
    out.i32(dispatch);
    out.i32(lib.refs.len() as i32);
    for t in 0..n {
        out.i32((t * 100) as i32);
    }
    out.0.extend_from_slice(&dir.0);
    out.0.extend_from_slice(&ti);
    for s in &segs[1..] {
        out.0.extend_from_slice(s);
    }
    for m in &members {
        out.0.extend_from_slice(m);
    }
    out.0
}

/// SaveAllChanges' work: write the file.
pub fn save(lib: &TypeLib) -> u32 {
    let data = build(lib);
    if data.is_empty() {
        return E_OUTOFMEMORY;
    }
    let mut p = lib.path.clone();
    p.push(0);
    // GENERIC_WRITE, CREATE_ALWAYS.
    let h = unsafe { CreateFileW(p.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0) };
    if h == u32::MAX {
        return STG_E_ACCESSDENIED;
    }
    let mut done = 0;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut done, 0) } != 0 && done as usize == data.len();
    unsafe { CloseHandle(h) };
    // A copy loaded before is out of date now.
    crate::typelib::forget(&lib.path);
    if ok { S_OK } else { STG_E_WRITEFAULT }
}

/// stdole's type libraries as files in the system directory:
/// STDOLE2.TLB (2.0) and STDOLE32.TLB (1.0), written from the built-in
/// types if they are not there. W32OLE needs no file, but a program's own
/// copy of Microsoft's OLEAUT32 (Office 97's setup has one) reads them
/// for the types other libraries import from stdole. Once a process, when
/// it initialises COM.
pub fn write_stdole_files() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 260) } as usize;
    if n == 0 || n >= 240 {
        return;
    }
    let mut data: Option<Vec<u8>> = None;
    for (file, major) in [("\\STDOLE2.TLB", 2u32), ("\\STDOLE32.TLB", 1)] {
        let mut p = buf[..n].to_vec();
        p.extend(file.encode_utf16());
        p.push(0);
        // GENERIC_WRITE, CREATE_NEW: kept if the file is there.
        let h = unsafe { CreateFileW(p.as_ptr(), 0x4000_0000, 0, 0, 1, 0x80, 0) };
        if h == u32::MAX {
            continue;
        }
        let d = data.get_or_insert_with(|| build(crate::typelib::stdole()));
        // The header's version (major | minor << 16) at 0x18.
        if d.len() >= 0x1c {
            d[0x18..0x1c].copy_from_slice(&major.to_le_bytes());
        }
        let mut done = 0;
        unsafe {
            WriteFile(h, d.as_ptr(), d.len() as u32, &mut done, 0);
            CloseHandle(h);
        }
    }
}
