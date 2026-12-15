//! MSFT type libraries: what MIDL, widl and ICreateTypeLib2 write. Layout
//! as Wine documents it (dlls/oleaut32/typelib.h): a header, the type
//! infos' offsets, a directory of segments (type infos, imports,
//! references, GUIDs, names, strings, type descriptions, array
//! descriptions, custom data), and per type its members' records.

use alloc::{boxed::Box, vec::Vec};

use crate::com::Guid;
use crate::typelib::*;

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn i32(&self, o: usize) -> Result<i32, u32> {
        let b = self.0.get(o..o + 4).ok_or(TYPE_E_INVDATAREAD)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i16(&self, o: usize) -> Result<i16, u32> {
        let b = self.0.get(o..o + 2).ok_or(TYPE_E_INVDATAREAD)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }
}

struct Seg {
    off: usize,
    len: usize,
}

struct Ctx<'a> {
    r: R<'a>,
    segs: Vec<Seg>,
}

const S_TYPEINFO: usize = 0;
const S_IMPINFO: usize = 1;
const S_IMPFILES: usize = 2;
const S_REFTAB: usize = 3;
const S_GUIDTAB: usize = 5;
const S_NAMETAB: usize = 7;
const S_STRINGTAB: usize = 8;
const S_TYPDESC: usize = 9;
const S_ARRAYDESC: usize = 10;
const S_CUSTDATA: usize = 11;

impl Ctx<'_> {
    fn seg(&self, s: usize) -> usize {
        self.segs[s].off
    }

    fn name(&self, o: i32) -> Vec<u16> {
        if o < 0 {
            return Vec::new();
        }
        let p = self.seg(S_NAMETAB) + o as usize;
        let Ok(n) = self.r.i32(p + 8) else { return Vec::new() };
        let n = (n & 0xff) as usize;
        self.r.0.get(p + 12..p + 12 + n).map(|s| s.iter().map(|&b| b as u16).collect()).unwrap_or_default()
    }

    fn string(&self, o: i32) -> Vec<u16> {
        if o < 0 {
            return Vec::new();
        }
        let p = self.seg(S_STRINGTAB) + o as usize;
        let Ok(n) = self.r.i16(p) else { return Vec::new() };
        self.r.0.get(p + 2..p + 2 + n as usize).map(|s| s.iter().map(|&b| b as u16).collect()).unwrap_or_default()
    }

    fn guid(&self, o: i32) -> Guid {
        if o < 0 {
            return Guid::NULL;
        }
        let p = self.seg(S_GUIDTAB) + o as usize;
        self.r.0.get(p..p + 16).map(Guid::from_bytes).unwrap_or(Guid::NULL)
    }

    /// An MSFT HREFTYPE as this library's.
    fn href(&self, h: i32) -> u32 {
        if h == -1 {
            return u32::MAX;
        }
        let h = h as u32;
        if h & 3 == 0 {
            (h / 100) << 2
        } else {
            HREF_EXTERNAL | ((h & !3) / 12) << 2 | 1
        }
    }

    /// A type: a base type (negative), else an entry of the type
    /// description table.
    fn tdesc(&self, t: i32, depth: u32) -> Result<TDesc, u32> {
        if t < 0 {
            return Ok(TDesc::Vt((t & 0xfff) as u16));
        }
        if depth > 16 {
            return Err(TYPE_E_INVDATAREAD);
        }
        let p = self.seg(S_TYPDESC) + t as usize;
        let vt = self.r.i16(p)? as u16;
        let a = self.r.i16(p + 4)?;
        let b = self.r.i16(p + 6)?;
        let inner = |s: &Self| -> Result<TDesc, u32> {
            if b < 0 { Ok(TDesc::Vt(a as u16 & 0xfff)) } else { s.tdesc(a as u16 as i32, depth + 1) }
        };
        Ok(match vt & 0xfff {
            VT_PTR => TDesc::Ptr(Box::new(inner(self)?)),
            VT_SAFEARRAY => TDesc::SafeArray(Box::new(inner(self)?)),
            VT_USERDEFINED => TDesc::User(self.href((a as u16 as u32 | (b as u16 as u32) << 16) as i32)),
            VT_CARRAY => {
                let q = self.seg(S_ARRAYDESC) + a as u16 as usize;
                let e = self.r.i16(q)?;
                let ef = self.r.i16(q + 2)?;
                let dims = self.r.i16(q + 4)? as usize;
                let elem = if ef < 0 { TDesc::Vt(e as u16 & 0xfff) } else { self.tdesc(e as u16 as i32, depth + 1)? };
                let mut bounds = Vec::new();
                for d in 0..dims.min(32) {
                    bounds.push((self.r.i32(q + 8 + 8 * d)? as u32, self.r.i32(q + 12 + 8 * d)?));
                }
                TDesc::CArray(Box::new(elem), bounds)
            }
            v => TDesc::Vt(v),
        })
    }

    /// A constant: in the offset itself (negative), else in the custom
    /// data segment.
    fn value(&self, o: i32) -> Option<Value> {
        if o < 0 {
            let vt = ((o as u32 & 0x7c00_0000) >> 26) as u16;
            return Some(Value::Int((o & 0x3ff_ffff) as i32, vt));
        }
        let p = self.seg(S_CUSTDATA) + o as usize;
        let vt = self.r.i16(p).ok()? as u16;
        Some(match vt {
            8 | VT_LPSTR | VT_LPWSTR => {
                let n = self.r.i32(p + 2).ok()?;
                if n < 0 {
                    Value::Str(Vec::new())
                } else {
                    Value::Str(self.r.0.get(p + 6..p + 6 + n as usize)?.iter().map(|&b| b as u16).collect())
                }
            }
            4 => Value::Real(f32::from_bits(self.r.i32(p + 2).ok()? as u32) as f64, vt),
            5 | 6 | 7 | 20 | 21 => {
                let lo = self.r.i32(p + 2).ok()? as u32 as u64;
                let hi = self.r.i32(p + 6).ok()? as u32 as u64;
                let bits = lo | hi << 32;
                if vt == 5 || vt == 7 { Value::Real(f64::from_bits(bits), vt) } else { Value::Int(bits as i32, vt) }
            }
            2 | 11 | 18 => Value::Int(self.r.i16(p + 2).ok()? as i32, vt),
            16 | 17 => Value::Int(*self.r.0.get(p + 2)? as i8 as i32, vt),
            _ => Value::Int(self.r.i32(p + 2).ok()?, vt),
        })
    }
}

fn do_funcs(c: &Ctx, base: usize, nf: usize, nv: usize) -> Result<Vec<Func>, u32> {
    let infolen = c.r.i32(base)? as usize;
    let mut rec = base + 4;
    let mut out: Vec<Func> = Vec::new();
    for i in 0..nf {
        let nameoff = c.r.i32(base + infolen + (nf + nv + i + 1) * 4)?;
        let reclen = (c.r.i32(rec)? & 0xffff) as usize;
        let datatype = c.r.i32(rec + 4)?;
        let flags = c.r.i32(rec + 8)? as u16;
        let vtoff = c.r.i16(rec + 12)? as u16;
        let fk = c.r.i32(rec + 16)?;
        let nargs = c.r.i16(rec + 20)? as usize;
        let nopt = c.r.i16(rec + 22)?;
        let memid = c.r.i32(base + infolen + (i + 1) * 4)?;
        let mut optional = reclen as isize - (nargs * 12) as isize;
        if fk & 0x1000 != 0 {
            optional -= (nargs * 4) as isize;
        }
        let doc = if optional > 28 { c.string(c.r.i32(rec + 28)?) } else { Vec::new() };
        let helpctx = if optional > 24 { c.r.i32(rec + 24)? as u32 } else { 0 };
        // oEntry: an ordinal or a name (a module's functions).
        let entry = if optional > 32 {
            let e = c.r.i32(rec + 32)?;
            if fk & 0x2000 != 0 { Some(Entry::Ordinal(e as u16)) } else { Some(c.string(e)).filter(|s| !s.is_empty()).map(Entry::Name) }
        } else {
            None
        };
        let funckind = (fk & 7) as u32;
        let invkind = ((fk >> 3) & 0xf) as u32;
        let mut f = Func {
            name: Vec::new(),
            memid,
            funckind,
            invkind,
            callconv: ((fk >> 8) & 0xf) as u32,
            ovft: if funckind == FUNC_DISPATCH { 0 } else { vtoff & !1 },
            flags,
            ret: c.tdesc(datatype, 0)?,
            params: Vec::new(),
            nopt,
            doc,
            helpctx,
            entry,
        };
        // The second of a property's get/put pair may have no name.
        let propish = |k: u32| matches!(k, INVOKE_PROPERTYGET | INVOKE_PROPERTYPUT | INVOKE_PROPERTYPUTREF);
        f.name = match out.last() {
            Some(prev) if nameoff == -1 && propish(prev.invkind) && propish(invkind) => prev.name.clone(),
            _ => c.name(nameoff),
        };
        let pinfo = rec + reclen - nargs * 12;
        for j in 0..nargs {
            let q = pinfo + j * 12;
            let pflags = c.r.i32(q + 8)? as u16;
            let mut p = Param { name: c.name(c.r.i32(q + 4)?), ty: c.tdesc(c.r.i32(q)?, 0)?, flags: pflags, default: None };
            if pflags & PARAMFLAG_FHASDEFAULT != 0 && fk & 0x1000 != 0 {
                let d = c.r.i32(rec + reclen - nargs * 16 + j * 4)?;
                p.default = c.value(d);
            }
            f.params.push(p);
        }
        out.push(f);
        rec += reclen;
    }
    Ok(out)
}

fn do_vars(c: &Ctx, base: usize, nf: usize, nv: usize) -> Result<Vec<Var>, u32> {
    let infolen = c.r.i32(base)? as usize;
    let mut rec = c.r.i32(base + infolen + ((nf + nv) * 2 + nf + 1) * 4)? as usize + base + 4;
    let mut out = Vec::new();
    for i in 0..nv {
        let nameoff = c.r.i32(base + infolen + (2 * nf + nv + i + 1) * 4)?;
        let reclen = (c.r.i32(rec)? & 0xff) as usize;
        let kind = c.r.i16(rec + 12)? as u32;
        let offs = c.r.i32(rec + 16)?;
        let mut v = Var {
            name: c.name(nameoff),
            memid: c.r.i32(base + infolen + (nf + i + 1) * 4)?,
            ty: c.tdesc(c.r.i32(rec + 4)?, 0)?,
            flags: c.r.i32(rec + 8)? as u16,
            kind,
            value: None,
            oinst: offs as u32,
            doc: if reclen > 24 { c.string(c.r.i32(rec + 24)?) } else { Vec::new() },
            helpctx: if reclen > 20 { c.r.i32(rec + 20)? as u32 } else { 0 },
        };
        if kind == VAR_CONST {
            v.value = c.value(offs);
        }
        out.push(v);
        rec += reclen;
    }
    Ok(out)
}

pub fn parse(data: &[u8]) -> Result<TypeLib, u32> {
    let r = R(data);
    let h = |i: usize| R(data).i32(4 * i);
    let ntypes = h(8)?.max(0) as usize;
    let varflags = h(5)?;
    let segdir = 0x54 + ntypes * 4 + if varflags & 0x100 != 0 { 4 } else { 0 };
    let mut segs = Vec::new();
    for i in 0..15 {
        let o = r.i32(segdir + 16 * i)?;
        let l = r.i32(segdir + 16 * i + 4)?;
        segs.push(Seg { off: o.max(0) as usize, len: l.max(0) as usize });
    }
    if r.i32(segdir + 12)? != 0x0f {
        return Err(TYPE_E_INVDATAREAD);
    }
    let c = Ctx { r, segs };
    let mut lib = TypeLib::new();
    lib.guid = c.guid(h(2)?);
    // (Word 3 is the language it was compiled in.)
    lib.lcid = h(4)? as u32;
    lib.syskind = (varflags & 0xf) as u32;
    let ver = h(6)? as u32;
    lib.major = ver as u16;
    lib.minor = (ver >> 16) as u16;
    lib.flags = h(7)? as u16;
    lib.doc = c.string(h(9)?);
    lib.helpctx = h(11)? as u32;
    lib.name = c.name(h(14)?);
    lib.helpfile = c.string(h(15)?);
    lib.dispatch = c.href(h(19)?);

    // Imported libraries, then the references into them.
    let mut files: Vec<(usize, usize)> = Vec::new(); // (offset, import index)
    let (fo, fl) = (c.seg(S_IMPFILES), c.segs[S_IMPFILES].len);
    let mut o = fo;
    while fl > 0 && o + 14 <= fo + fl {
        let g = c.guid(c.r.i32(o)?);
        let lcid = c.r.i32(o + 4)? as u32;
        let major = c.r.i16(o + 8)? as u16;
        let minor = c.r.i16(o + 10)? as u16;
        let size = (c.r.i16(o + 12)? as u16 >> 2) as usize;
        lib.imports.push(Import { guid: g, major, minor, lcid });
        files.push((o - fo, lib.imports.len() - 1));
        o = (o + 14 + size + 3) & !3;
    }
    let (io, il) = (c.seg(S_IMPINFO), c.segs[S_IMPINFO].len);
    let mut k = 0;
    while il > 0 && k + 12 <= il {
        let flags = c.r.i32(io + k)?;
        let file = c.r.i32(io + k + 4)? as usize;
        let og = c.r.i32(io + k + 8)?;
        let import = files.iter().find(|f| f.0 == file).map_or(usize::MAX, |f| f.1);
        lib.refs.push(if flags & 0x1_0000 != 0 {
            Ref { import, index: 0, guid: Some(c.guid(og)) }
        } else {
            Ref { import, index: og as u32, guid: None }
        });
        k += 12;
    }

    let ti = c.seg(S_TYPEINFO);
    for t in 0..ntypes {
        let b = ti + t * 100;
        let f = |i: usize| c.r.i32(b + 4 * i);
        let kind = f(0)?;
        let mut info = Info::new((kind & 0xf) as u32);
        info.align = ((kind >> 11) & 0x1f) as u16;
        let celem = f(6)? as u32;
        let (nf, nv) = ((celem & 0xffff) as usize, (celem >> 16) as usize);
        info.guid = c.guid(f(11)?);
        info.flags = f(12)? as u16;
        info.name = c.name(f(13)?);
        let ver = f(14)? as u32;
        info.major = ver as u16;
        info.minor = (ver >> 16) as u16;
        info.doc = c.string(f(15)?);
        info.helpctx = f(17)? as u32;
        let nimpl = c.r.i16(b + 0x4c)? as usize;
        info.vft = c.r.i16(b + 0x4e)? as u16;
        if info.kind == TKIND_DISPATCH && info.flags & 0x40 == 0 {
            // Stored as 4 bytes a method: its vtable is IDispatch's.
            info.vft = 28;
        }
        info.size = f(20)? as u32;
        let dt1 = f(21)?;
        let memoff = f(1)?;
        if nf > 0 && memoff >= 0 {
            info.funcs = do_funcs(&c, memoff as usize, nf, nv)?;
        }
        if nv > 0 && memoff >= 0 {
            info.vars = do_vars(&c, memoff as usize, nf, nv)?;
        }
        match info.kind {
            TKIND_ALIAS => info.alias = Some(c.tdesc(dt1, 0)?),
            TKIND_MODULE => info.dll = c.string(dt1),
            TKIND_COCLASS => {
                let mut o = dt1;
                for _ in 0..nimpl {
                    if o < 0 {
                        break;
                    }
                    let p = c.seg(S_REFTAB) + o as usize;
                    info.impls.push((c.href(c.r.i32(p)?), c.r.i32(p + 4)?));
                    o = c.r.i32(p + 12)?;
                }
            }
            TKIND_DISPATCH => {
                // What a dispinterface inherits is IDispatch (a dual
                // interface's base is its TKIND_INTERFACE view's).
                info.impls.push((lib.dispatch, 0));
                if dt1 != -1 && info.dual() {
                    info.impls[0] = (c.href(dt1), 0);
                }
            }
            _ => {
                if nimpl > 0 {
                    info.impls.push((c.href(dt1), 0));
                }
            }
        }
        lib.infos.push(info);
    }
    Ok(lib)
}
