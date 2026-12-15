//! SLTG type libraries: the older format OLE's ICreateTypeLib wrote
//! (Delphi's type library editor and many tools of its time). Layout as
//! Wine documents it (dlls/oleaut32/typelib.h): a header, a directory of
//! blocks (one per type, then the library block), each type's block a
//! header, its references to other types, its members and a tail with
//! its counts and sizes; names live in one table after the library
//! block. Help strings are compressed and not read (they come back
//! empty).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{parse_guid, Guid, LIBID_STDOLE};
use crate::typelib::*;

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn u8(&self, o: usize) -> Result<u8, u32> {
        self.0.get(o).copied().ok_or(TYPE_E_INVDATAREAD)
    }
    fn u16(&self, o: usize) -> Result<u16, u32> {
        Ok(u16::from_le_bytes([self.u8(o)?, self.u8(o + 1)?]))
    }
    fn u32(&self, o: usize) -> Result<u32, u32> {
        Ok(self.u16(o)? as u32 | (self.u16(o + 2)? as u32) << 16)
    }
    fn guid(&self, o: usize) -> Result<Guid, u32> {
        Ok(Guid::from_bytes(self.0.get(o..o + 16).ok_or(TYPE_E_INVDATAREAD)?))
    }
    /// A counted string (WORD length, 0xffff for none).
    fn counted(&self, o: usize) -> Result<(Vec<u16>, usize), u32> {
        let n = self.u16(o)?;
        if n == 0xffff {
            return Ok((Vec::new(), 2));
        }
        let s = self.0.get(o + 2..o + 2 + n as usize).ok_or(TYPE_E_INVDATAREAD)?;
        Ok((s.iter().map(|&b| b as u16).collect(), n as usize + 2))
    }
    /// A NUL-terminated string.
    fn cstr(&self, o: usize) -> Vec<u16> {
        let mut v = Vec::new();
        let mut i = o;
        while let Some(&b) = self.0.get(i) {
            if b == 0 {
                break;
            }
            v.push(b as u16);
            i += 1;
        }
        v
    }
}

/// A type: its words at `o` (the first also has a parameter's flags).
/// Returns the description and the offset after it.
fn do_type(r: &R, mut o: usize, blk: usize, refs: &[u32]) -> Result<(TDesc, usize), u32> {
    let mut wraps: Vec<u16> = Vec::new();
    let base;
    loop {
        let w = r.u16(o)?;
        if w & 0xe00 == 0xe00 {
            wraps.push(VT_PTR);
        }
        match w & 0x3f {
            VT_PTR => {
                wraps.push(VT_PTR);
                o += 2;
            }
            VT_SAFEARRAY => {
                wraps.push(VT_SAFEARRAY);
                o += 4;
            }
            VT_USERDEFINED => {
                let n = (r.u16(o + 2)? / 4) as usize;
                base = TDesc::User(refs.get(n).copied().unwrap_or(u32::MAX));
                o += 4;
                break;
            }
            VT_CARRAY => {
                // A SAFEARRAY-like descriptor at blk + the next word: its
                // dimensions and bounds; the element type follows.
                let sa = blk + r.u16(o + 2)? as usize;
                let dims = r.u16(sa)? as usize;
                let mut b = Vec::new();
                for d in 0..dims.min(32) {
                    b.push((r.u32(sa + 16 + 8 * d)?, r.u32(sa + 20 + 8 * d)? as i32));
                }
                let (elem, next) = do_type(r, o + 4, blk, refs)?;
                base = TDesc::CArray(Box::new(elem), b);
                o = next;
                break;
            }
            v => {
                base = TDesc::Vt(v);
                o += 2;
                break;
            }
        }
    }
    let mut t = base;
    for w in wraps.into_iter().rev() {
        t = if w == VT_SAFEARRAY { TDesc::SafeArray(Box::new(t)) } else { TDesc::Ptr(Box::new(t)) };
    }
    Ok((t, o))
}

fn elem_flags(w: u16) -> u16 {
    let mut f = if w & 0xc000 == 0xc000 {
        0
    } else if w & 0x8000 != 0 {
        PARAMFLAG_FIN | PARAMFLAG_FOUT
    } else if w & 0x4000 != 0 {
        PARAMFLAG_FOUT
    } else {
        PARAMFLAG_FIN
    };
    if w & 0x2000 != 0 {
        f |= PARAMFLAG_FLCID;
    }
    if w & 0x80 != 0 {
        f |= PARAMFLAG_FRETVAL;
    }
    f
}

/// A type's reference table: its references as this library's
/// HREFTYPEs (adding imported libraries and references as needed).
fn do_refs(r: &R, o: usize, names: usize, lib: &mut TypeLib) -> Result<Vec<u32>, u32> {
    if r.u8(o)? != 0xdf {
        return Ok(Vec::new());
    }
    let n = r.u32(o + 0x44)? as usize / 8;
    let mut p = o + 0x48 + n * 8 + 7;
    let mut out = Vec::new();
    for _ in 0..n {
        let (s, len) = r.counted(p)?;
        p += len;
        // "*\Rxxxx*#n": xxxx ffff for this library, else the offset of
        // the other library's "*\G{guid}#maj.min#lcid#path#..." in the
        // name table; n the type's index there.
        let txt: Vec<u8> = s.iter().map(|&c| c as u8).collect();
        let parse = || -> Option<(u32, u32)> {
            let t = txt.strip_prefix(b"*\\R")?;
            let star = t.iter().position(|&c| c == b'*')?;
            let lo = u32::from_str_radix(core::str::from_utf8(&t[..star]).ok()?, 16).ok()?;
            let rest = t[star..].strip_prefix(b"*#")?;
            let num = u32::from_str_radix(core::str::from_utf8(rest).ok()?, 16).ok()?;
            Some((lo, num))
        };
        let Some((lo, num)) = parse() else {
            out.push(u32::MAX);
            continue;
        };
        if lo == 0xffff {
            out.push(num << 2);
            continue;
        }
        let spec = r.cstr(names + lo as usize);
        // *\G{...}#maj.min#lcid#...
        let g = spec.get(3..41).and_then(parse_guid).unwrap_or(Guid::NULL);
        let rest: Vec<u8> = spec.get(41..).unwrap_or(&[]).iter().map(|&c| c as u8).collect();
        let mut fields = rest.split(|&c| c == b'#');
        let ver = fields.next().unwrap_or(b"1.0");
        let lcid = fields.next().and_then(|l| u32::from_str_radix(core::str::from_utf8(l).ok()?, 16).ok()).unwrap_or(0);
        let mut vs = ver.split(|&c| c == b'.');
        let major = vs.next().and_then(|v| u16::from_str_radix(core::str::from_utf8(v).ok()?, 16).ok()).unwrap_or(1);
        let minor = vs.next().and_then(|v| u16::from_str_radix(core::str::from_utf8(v).ok()?, 16).ok()).unwrap_or(0);
        let import = match lib.imports.iter().position(|i| i.guid == g) {
            Some(i) => i,
            None => {
                lib.imports.push(Import { guid: g, major, minor, lcid });
                lib.imports.len() - 1
            }
        };
        let ri = match lib.refs.iter().position(|x| x.import == import && x.index == num) {
            Some(i) => i,
            None => {
                lib.refs.push(Ref { import, index: num, guid: None });
                lib.refs.len() - 1
            }
        };
        let href = HREF_EXTERNAL | (ri as u32) << 2 | 1;
        if g == LIBID_STDOLE && num == 4 && lib.dispatch == u32::MAX {
            lib.dispatch = href;
        }
        out.push(href);
    }
    Ok(out)
}

fn do_impls(r: &R, o: usize, blk: usize, one: bool, refs: &[u32]) -> Result<Vec<(u32, i32)>, u32> {
    let mut out = Vec::new();
    let mut p = o;
    for _ in 0..64 {
        let flags = r.u8(p + 6)? as i32;
        let n = r.u16(p + 0xa)? as usize;
        out.push((refs.get(n).copied().unwrap_or(u32::MAX), flags));
        let next = r.u16(p + 2)?;
        if next == 0xffff || one {
            break;
        }
        p = blk + next as usize;
    }
    Ok(out)
}

fn do_vars(r: &R, blk: usize, first: usize, n: usize, names: usize, refs: &[u32]) -> Result<Vec<Var>, u32> {
    let mut out: Vec<Var> = Vec::new();
    let mut p = first;
    for _ in 0..n {
        let magic = r.u8(p)?;
        if magic != 0x0a && magic != 0x2a {
            break;
        }
        let flags = r.u8(p + 1)?;
        let next = r.u16(p + 2)?;
        let nm = r.u16(p + 4)?;
        let offs = r.u16(p + 6)?;
        let ty_at = if flags & 0x02 != 0 { p + 8 } else { blk + r.u16(p + 8)? as usize };
        let (ty, _) = do_type(r, ty_at, blk, refs)?;
        let name = if nm == 0xfffe { out.last().map(|v| v.name.clone()).unwrap_or_default() } else { r.cstr(names + nm as usize) };
        let mut v = Var {
            name,
            memid: r.u32(p + 10)? as i32,
            ty,
            flags: 0,
            kind: VAR_PERINSTANCE,
            value: None,
            oinst: offs as u32,
            doc: Vec::new(),
            helpctx: 0,
        };
        if flags & 0x40 != 0 {
            v.kind = VAR_DISPATCH;
        } else if flags & 0x10 != 0 {
            v.kind = VAR_CONST;
            v.value = Some(if flags & 0x08 != 0 {
                Value::Int(offs as i16 as i32, 22)
            } else {
                match v.ty {
                    TDesc::Vt(8) | TDesc::Vt(VT_LPSTR) | TDesc::Vt(VT_LPWSTR) => {
                        Value::Str(r.counted(blk + offs as usize)?.0)
                    }
                    _ => Value::Int(r.u32(blk + offs as usize)? as i32, 22),
                }
            });
        }
        if magic == 0x2a {
            v.flags = r.u16(p + 18)?;
        }
        if flags & 0x80 != 0 {
            v.flags |= 1; // VARFLAG_FREADONLY
        }
        out.push(v);
        if next == 0xffff {
            break;
        }
        p = blk + next as usize;
    }
    Ok(out)
}

fn do_funcs(r: &R, blk: usize, first: usize, n: usize, names: usize, refs: &[u32]) -> Result<Vec<Func>, u32> {
    let mut out = Vec::new();
    let mut p = first;
    for _ in 0..n {
        let magic = r.u8(p)?;
        let funckind = match magic & !0x20 {
            0x4c => FUNC_PUREVIRTUAL,
            0xcb => FUNC_DISPATCH,
            0x8b => FUNC_STATIC,
            _ => break,
        };
        let inv = r.u8(p + 1)?;
        let next = r.u16(p + 2)?;
        let name = r.cstr(names + r.u16(p + 4)? as usize);
        let memid = r.u32(p + 6)? as i32;
        let arg_off = r.u16(p + 14)? as usize;
        let nacc = r.u8(p + 16)?;
        let rno = r.u8(p + 17)?;
        let ret_at = if rno & 0x80 != 0 { p + 18 } else { blk + r.u16(p + 18)? as usize };
        let (ret, _) = do_type(r, ret_at, blk, refs)?;
        let vtblpos = r.u16(p + 20)?;
        let ffl = if magic & 0x20 != 0 { r.u16(p + 22)? } else { 0 };
        let nparams = (nacc >> 3) as usize;
        let nopt = ((rno & 0x7e) >> 1) as i16;
        let mut params = Vec::new();
        let mut a = blk + arg_off;
        for i in 0..nparams {
            let pn = r.u16(a)?;
            a += 2;
            let (ty, fl) = if pn & 1 == 0 {
                let at = blk + r.u16(a)? as usize;
                a += 2;
                (do_type(r, at, blk, refs)?.0, elem_flags(r.u16(at)?))
            } else {
                let fl = elem_flags(r.u16(a)?);
                let (t, next) = do_type(r, a, blk, refs)?;
                a = next;
                (t, fl)
            };
            let mut flags = fl;
            if nparams - i <= nopt as usize {
                flags |= PARAMFLAG_FOPT;
            }
            let pname = if pn & !1 == 0xfffe { name.clone() } else { r.cstr(names + (pn & !1) as usize) };
            params.push(Param { name: pname, ty, flags, default: None });
        }
        out.push(Func {
            name,
            memid,
            funckind,
            invkind: (inv >> 4) as u32,
            callconv: (nacc & 7) as u32,
            ovft: if funckind == FUNC_DISPATCH { 0 } else { vtblpos & !1 },
            flags: ffl,
            ret,
            params,
            nopt,
            doc: Vec::new(),
            helpctx: 0,
            entry: None,
        });
        if next == 0xffff {
            break;
        }
        p = blk + next as usize;
    }
    Ok(out)
}

pub fn parse(data: &[u8]) -> Result<TypeLib, u32> {
    let r = R(data);
    let nblk = r.u16(4)? as usize;
    let first = r.u16(10)? as usize;
    if nblk < 2 {
        return Err(TYPE_E_INVDATAREAD);
    }
    let entries: Vec<(usize, usize, usize)> = (0..nblk - 1)
        .map(|i| Ok((r.u32(0x24 + 8 * i)? as usize, r.u16(0x28 + 8 * i)? as usize, r.u16(0x2a + 8 * i)? as usize)))
        .collect::<Result<_, u32>>()?;
    let magic = 0x24 + 8 * (nblk - 1);
    if data.get(magic..magic + 8) != Some(b"\x01CompObj") {
        return Err(TYPE_E_INVDATAREAD);
    }
    let first_blk = magic + 13 + 11 * (nblk - 2) + 9;
    // The blocks in file order (the library block last).
    let mut blocks = Vec::new();
    let mut order = first.wrapping_sub(1);
    let mut p = first_blk;
    for _ in 0..nblk {
        let Some(&(len, _, next)) = entries.get(order) else { return Err(TYPE_E_INVDATAREAD) };
        blocks.push(p);
        if next == 0 {
            break;
        }
        p += len;
        order = next - 1;
    }
    let lb = *blocks.last().ok_or(TYPE_E_INVDATAREAD)?;
    if r.u16(lb)? != 0x51cc {
        return Err(TYPE_E_INVDATAREAD);
    }
    let mut lib = TypeLib::new();
    let mut o = lb + 6;
    let w = r.u16(o)?;
    if w != 0xffff {
        o += w as usize;
    }
    o += 2;
    let (doc, n) = r.counted(o)?;
    o += n;
    let (helpfile, n) = r.counted(o)?;
    o += n;
    lib.doc = doc;
    lib.helpfile = helpfile;
    lib.helpctx = r.u32(o)?;
    o += 4;
    lib.syskind = r.u16(o)? as u32;
    o += 2;
    lib.lcid = r.u16(o)? as u32;
    if lib.lcid & 0xfc00 == 0 {
        lib.lcid &= 0x3ff;
    } else {
        lib.lcid = 0;
    }
    o += 2 + 4;
    lib.flags = r.u16(o)?;
    lib.major = r.u16(o + 2)?;
    lib.minor = r.u16(o + 4)?;
    lib.guid = r.guid(o + 6)?;
    o += 6 + 16 + 0x40;
    let count = r.u16(o)? as usize;
    o += 2;
    struct Other {
        name: usize,
        guid: Guid,
    }
    let mut others = Vec::new();
    for _ in 0..count {
        let mut len = 0usize;
        let w = r.u16(o)?;
        if w != 0xffff {
            len += w as usize;
        }
        let w = r.u16(o + 2 + len)?;
        if w != 0xffff {
            len += w as usize;
        }
        let name = r.u16(o + len + 6)? as usize;
        let extra = r.u16(o + 8 + len)? as usize;
        len += extra;
        let guid = r.guid(o + 18 + len)?;
        others.push(Other { name, guid });
        o += len + 36;
    }
    let mut names = lb + r.u32(o)? as usize;
    if r.u16(names)? == 0x0200 {
        names += 0x20;
    }
    names += 0x216 + 2;
    lib.name = r.cstr(names + r.u16(lb + 4)? as usize);

    for (k, &bp) in blocks[..blocks.len() - 1].iter().enumerate() {
        let Some(other) = others.get(k) else { break };
        if r.u16(bp)? != 0x0501 {
            return Err(TYPE_E_INVDATAREAD);
        }
        let href_table = r.u32(bp + 2)?;
        let elem = r.u32(bp + 10)? as usize;
        let raw_kind = r.u8(bp + 0x1d)? as u32;
        let mut info = Info::new(raw_kind);
        info.major = r.u16(bp + 0x12)?;
        info.minor = r.u16(bp + 0x14)?;
        info.flags = (r.u8(bp + 0x1a)? >> 3) as u16 | (r.u8(bp + 0x1b)? as u16) << 5;
        info.name = r.cstr(names + other.name);
        info.guid = other.guid;
        if info.flags & TYPEFLAG_FDUAL != 0 {
            info.kind = TKIND_DISPATCH;
        }
        let mh = bp + elem;
        let blk = mh + 9;
        let tail = blk + r.u32(mh + 5)? as usize;
        let t = |i: usize| r.u16(tail + 2 * i);
        let (cfuncs, cvars) = (t(0)? as usize, t(1)? as usize);
        let (funcs_off, vars_off, impls_off) = (t(4)?, t(5)?, t(6)?);
        info.size = t(16)? as u32;
        info.align = t(17)?;
        info.vft = t(20)?;
        let refs = if href_table != 0xffff_ffff { do_refs(&r, bp + href_table as usize, names, &mut lib)? } else { Vec::new() };
        let has_impl = r.u16(blk)? == 0x004a;
        match raw_kind {
            TKIND_ENUM | TKIND_RECORD | TKIND_UNION => {
                if vars_off != 0xffff {
                    info.vars = do_vars(&r, blk, blk + vars_off as usize, cvars, names, &refs)?;
                }
            }
            TKIND_INTERFACE => {
                if has_impl {
                    info.impls = do_impls(&r, blk, blk, true, &refs)?;
                }
                if funcs_off != 0xffff {
                    info.funcs = do_funcs(&r, blk, blk + funcs_off as usize, cfuncs, names, &refs)?;
                }
            }
            TKIND_COCLASS => {
                if has_impl {
                    info.impls = do_impls(&r, blk, blk, false, &refs)?;
                }
            }
            TKIND_ALIAS => {
                let a = t(10)?;
                info.alias = Some(if t(14)? != 0 { TDesc::Vt(a) } else { do_type(&r, blk + a as usize, blk, &refs)?.0 });
            }
            TKIND_DISPATCH | TKIND_MODULE => {
                if vars_off != 0xffff {
                    info.vars = do_vars(&r, blk, blk + vars_off as usize, cvars, names, &refs)?;
                }
                if funcs_off != 0xffff {
                    info.funcs = do_funcs(&r, blk, blk + funcs_off as usize, cfuncs, names, &refs)?;
                }
                if raw_kind == TKIND_DISPATCH {
                    if impls_off != 0xffff {
                        info.impls = do_impls(&r, blk, blk + impls_off as usize, false, &refs)?;
                    }
                    info.vft = (info.funcs.len() * 4) as u16;
                }
            }
            _ => {}
        }
        lib.infos.push(info);
    }
    // A dispinterface inherits IDispatch: one that names none gets it.
    if lib.dispatch == u32::MAX && lib.infos.iter().any(|i| i.kind == TKIND_DISPATCH) {
        lib.imports.push(Import { guid: LIBID_STDOLE, major: 2, minor: 0, lcid: 0 });
        lib.refs.push(Ref { import: lib.imports.len() - 1, index: 4, guid: None });
        lib.dispatch = HREF_EXTERNAL | ((lib.refs.len() - 1) as u32) << 2 | 1;
    }
    for i in 0..lib.infos.len() {
        if lib.infos[i].kind == TKIND_DISPATCH && lib.infos[i].impls.is_empty() {
            let d = lib.dispatch;
            lib.infos[i].impls.push((d, 0));
        }
    }
    Ok(lib)
}
