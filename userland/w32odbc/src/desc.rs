//! Descriptors: an ODBC 3 driver's, by the driver manager's handles.

use crate::conv::{Enc, In, Out, Unit};
use crate::driver::{self, told};
use crate::handles::{self, Desc};
use crate::stmt::text_field;
use crate::*;

fn enter(h: usize, f: usize) -> Result<&'static Desc, Ret> {
    let d = handles::desc(h).ok_or(INVALID_HANDLE)?;
    d.diag.clear();
    if !d.drv.has(f) {
        return Err(d.diag.post("IM001"));
    }
    Ok(d)
}

/// A field that is a string (1 is a column attribute's number only).
fn is_text(id: i16) -> bool {
    id != 1 && text_field(id as u16)
}

fn get_field(e: Enc, h: usize, n: i16, id: i16, val: usize, cap: i32, len: usize) -> Ret {
    let f = driver::GET_DESC_FIELD;
    let d = match enter(h, f) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if !is_text(id) {
        return d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as usize, id as i32 as usize, val, cap as usize, len]));
    }
    if cap < 0 {
        return d.diag.post("HY090");
    }
    let mut o = Out::new(e, d.drv.enc(f), Unit::Bytes, val, cap, len, true);
    let a = o.args();
    let r = d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as usize, id as i32 as usize, a[0], a[1], a[2]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescField(h: usize, n: i16, id: i16, val: usize, cap: i32, len: usize) -> Ret {
    told("SQLGetDescField", get_field(Enc::A, h, n, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescFieldW(h: usize, n: i16, id: i16, val: usize, cap: i32, len: usize) -> Ret {
    told("SQLGetDescFieldW", get_field(Enc::W, h, n, id, val, cap, len))
}

fn set_field(e: Enc, h: usize, n: i16, id: i16, val: usize, len: i32) -> Ret {
    let f = driver::SET_DESC_FIELD;
    let d = match enter(h, f) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let i = if is_text(id) {
        match In::new(e, d.drv.enc(f), val, len, Unit::Bytes) {
            Ok(i) => Some(i),
            Err(()) => return d.diag.post("HY090"),
        }
    } else {
        None
    };
    let (p, len) = i.as_ref().map_or((val, len), |i| (i.p, i.len));
    d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as usize, id as i32 as usize, p, len as usize]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescField(h: usize, n: i16, id: i16, val: usize, len: i32) -> Ret {
    told("SQLSetDescField", set_field(Enc::A, h, n, id, val, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescFieldW(h: usize, n: i16, id: i16, val: usize, len: i32) -> Ret {
    told("SQLSetDescFieldW", set_field(Enc::W, h, n, id, val, len))
}

fn get_rec(e: Enc, h: usize, n: i16, buf: usize, cap: i16, len: usize, rest: [usize; 6]) -> Ret {
    let f = driver::GET_DESC_REC;
    let d = match enter(h, f) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if cap < 0 {
        return d.diag.post("HY090");
    }
    let mut o = Out::new(e, d.drv.enc(f), Unit::Chars, buf, cap as i32, len, false);
    let a = o.args();
    let t = rest;
    let r = d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as usize, a[0], a[1], a[2], t[0], t[1], t[2], t[3], t[4], t[5]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescRec(h: usize, n: i16, buf: usize, cap: i16, len: usize, ty: usize, sub: usize, size: usize, prec: usize, scale: usize, null: usize) -> Ret {
    told("SQLGetDescRec", get_rec(Enc::A, h, n, buf, cap, len, [ty, sub, size, prec, scale, null]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescRecW(h: usize, n: i16, buf: usize, cap: i16, len: usize, ty: usize, sub: usize, size: usize, prec: usize, scale: usize, null: usize) -> Ret {
    told("SQLGetDescRecW", get_rec(Enc::W, h, n, buf, cap, len, [ty, sub, size, prec, scale, null]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescRec(h: usize, n: i16, ty: i16, sub: i16, size: isize, prec: i16, scale: i16, data: usize, len: usize, ind: usize) -> Ret {
    match enter(h, driver::SET_DESC_REC) {
        Ok(d) => {
            let s = |v: i16| v as i32 as usize;
            let r = d.drv.call(driver::SET_DESC_REC, &[d.h, s(n), s(ty), s(sub), size as usize, s(prec), s(scale), data, len, ind]);
            told("SQLSetDescRec", d.diag.from_driver(r))
        }
        Err(r) => r,
    }
}

/// Between two descriptors of one driver (its own environment's).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLCopyDesc(from: usize, to: usize) -> Ret {
    let Some(s) = handles::desc(from) else { return INVALID_HANDLE };
    match enter(to, driver::COPY_DESC) {
        Ok(d) if !core::ptr::eq(s.drv, d.drv) => d.diag.post("HYC00"),
        Ok(d) => told("SQLCopyDesc", d.diag.from_driver(d.drv.call(driver::COPY_DESC, &[s.h, d.h]))),
        Err(r) => r,
    }
}
