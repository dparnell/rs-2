//! Descriptors: an ODBC 3 driver's, by the driver manager's handles.

use crate::conv::{Enc, In, Out, Unit};
use crate::driver::{self, told};
use crate::handles::{self, Desc};
use crate::stmt::text_field;
use crate::*;

fn enter(h: u32, f: usize) -> Result<&'static Desc, Ret> {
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

fn get_field(e: Enc, h: u32, n: i16, id: i16, val: u32, cap: i32, len: u32) -> Ret {
    let f = driver::GET_DESC_FIELD;
    let d = match enter(h, f) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if !is_text(id) {
        return d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as u32, id as i32 as u32, val, cap as u32, len]));
    }
    if cap < 0 {
        return d.diag.post("HY090");
    }
    let mut o = Out::new(e, d.drv.enc(f), Unit::Bytes, val, cap, len, true);
    let a = o.args();
    let r = d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as u32, id as i32 as u32, a[0], a[1], a[2]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescField(h: u32, n: i16, id: i16, val: u32, cap: i32, len: u32) -> Ret {
    told("SQLGetDescField", get_field(Enc::A, h, n, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescFieldW(h: u32, n: i16, id: i16, val: u32, cap: i32, len: u32) -> Ret {
    told("SQLGetDescFieldW", get_field(Enc::W, h, n, id, val, cap, len))
}

fn set_field(e: Enc, h: u32, n: i16, id: i16, val: u32, len: i32) -> Ret {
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
    d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as u32, id as i32 as u32, p, len as u32]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescField(h: u32, n: i16, id: i16, val: u32, len: i32) -> Ret {
    told("SQLSetDescField", set_field(Enc::A, h, n, id, val, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescFieldW(h: u32, n: i16, id: i16, val: u32, len: i32) -> Ret {
    told("SQLSetDescFieldW", set_field(Enc::W, h, n, id, val, len))
}

fn get_rec(e: Enc, h: u32, n: i16, buf: u32, cap: i16, len: u32, rest: [u32; 6]) -> Ret {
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
    let r = d.diag.from_driver(d.drv.call(f, &[d.h, n as i32 as u32, a[0], a[1], a[2], t[0], t[1], t[2], t[3], t[4], t[5]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescRec(h: u32, n: i16, buf: u32, cap: i16, len: u32, ty: u32, sub: u32, size: u32, prec: u32, scale: u32, null: u32) -> Ret {
    told("SQLGetDescRec", get_rec(Enc::A, h, n, buf, cap, len, [ty, sub, size, prec, scale, null]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDescRecW(h: u32, n: i16, buf: u32, cap: i16, len: u32, ty: u32, sub: u32, size: u32, prec: u32, scale: u32, null: u32) -> Ret {
    told("SQLGetDescRecW", get_rec(Enc::W, h, n, buf, cap, len, [ty, sub, size, prec, scale, null]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetDescRec(h: u32, n: i16, ty: i16, sub: i16, size: i32, prec: i16, scale: i16, data: u32, len: u32, ind: u32) -> Ret {
    match enter(h, driver::SET_DESC_REC) {
        Ok(d) => {
            let s = |v: i16| v as i32 as u32;
            let r = d.drv.call(driver::SET_DESC_REC, &[d.h, s(n), s(ty), s(sub), size as u32, s(prec), s(scale), data, len, ind]);
            told("SQLSetDescRec", d.diag.from_driver(r))
        }
        Err(r) => r,
    }
}

/// Between two descriptors of one driver (its own environment's).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLCopyDesc(from: u32, to: u32) -> Ret {
    let Some(s) = handles::desc(from) else { return INVALID_HANDLE };
    match enter(to, driver::COPY_DESC) {
        Ok(d) if !core::ptr::eq(s.drv, d.drv) => d.diag.post("HYC00"),
        Ok(d) => told("SQLCopyDesc", d.diag.from_driver(d.drv.call(driver::COPY_DESC, &[s.h, d.h]))),
        Err(r) => r,
    }
}
