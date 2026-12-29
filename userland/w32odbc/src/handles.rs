//! The handles programs hold: the addresses of these, checked against a
//! table of the live ones, so a stale or wrong handle is
//! SQL_INVALID_HANDLE.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::diag::Diag;
use crate::driver::Driver;
use crate::util::*;
use crate::*;

/// A live handle by its address: its kind.
static LIVE: Global<BTreeMap<usize, usize>> = Global::new(BTreeMap::new());

pub struct Env {
    pub diag: Diag,
    /// SQL_ATTR_ODBC_VERSION: 2, 3 or 380; 0 not set yet.
    pub ver: Cell<usize>,
    /// SQL_ATTR_CONNECTION_POOLING and SQL_ATTR_CP_MATCH.
    pub pooling: Cell<usize>,
    pub cp_match: Cell<usize>,
    pub dbcs: Global<Vec<&'static Dbc>>,
    pub drivers: Global<Vec<&'static Driver>>,
    /// What SQLDataSources and SQLDrivers have still to tell.
    pub dsns: Global<Vec<(W, W)>>,
    pub drvs: Global<Vec<W>>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Link {
    Off,
    /// SQLBrowseConnect wants more.
    Browsing,
    On,
}

/// An attribute set before connecting.
pub struct Attr {
    pub id: i32,
    pub val: usize,
    /// A string's text (then `val` is nothing).
    pub text: Option<W>,
    pub len: i32,
}

pub struct Dbc {
    pub diag: Diag,
    pub env: &'static Env,
    pub drv: Cell<Option<&'static Driver>>,
    /// The driver's connection.
    pub h: Cell<usize>,
    pub link: Cell<Link>,
    pub attrs: Global<Vec<Attr>>,
    pub stmts: Global<Vec<&'static Stmt>>,
    pub descs: Global<Vec<&'static Desc>>,
    /// SQL_ATTR_ODBC_CURSORS, SQL_ATTR_TRACE.
    pub cursors: Cell<usize>,
    pub trace: Cell<usize>,
    pub trace_file: Global<W>,
    /// The program connected with the ANSI functions.
    pub ansi: Cell<bool>,
}

/// How far a statement is.
#[derive(Clone, Copy, PartialEq)]
pub enum Run {
    No,
    Prepared,
    Done,
}

/// Whether a statement has a cursor: after executing only the driver
/// knows, until a call shows it.
#[derive(Clone, Copy, PartialEq)]
pub enum Cur {
    No,
    Maybe,
    Open,
}

/// The statement attributes an ODBC 2 driver does not have: the driver
/// manager gives them to SQLExtendedFetch and SQLParamOptions.
#[derive(Clone, Copy)]
pub struct Rows {
    pub array: usize,
    pub status: usize,
    pub fetched: usize,
    pub bookmark: usize,
    pub params: usize,
    pub processed: usize,
}

pub struct Stmt {
    pub diag: Diag,
    pub dbc: &'static Dbc,
    pub drv: &'static Driver,
    /// The driver's statement.
    pub h: usize,
    pub run: Cell<Run>,
    pub prepared: Cell<bool>,
    pub cur: Cell<Cur>,
    /// The function (its number) that SQL_NEED_DATA came from, 0 none.
    pub need: Cell<usize>,
    /// The function still executing, 0 none, and its strings, which the
    /// driver may read until it is done.
    pub busy: Cell<usize>,
    pub keep: Global<Vec<conv::In>>,
    pub rows: Cell<Rows>,
}

pub struct Desc {
    pub diag: Diag,
    pub dbc: &'static Dbc,
    pub drv: &'static Driver,
    pub h: usize,
    /// The statement whose own it is, 0: made by the program.
    pub of: usize,
}

/// A new handle.
pub fn live<T>(kind: usize, v: T) -> &'static T {
    let r: &'static T = Box::leak(Box::new(v));
    LIVE.with(|l| l.insert(r as *const T as usize, kind));
    r
}

pub fn id<T>(r: &T) -> usize {
    r as *const T as usize
}

/// The handle is gone.
pub fn dead<T>(r: &'static T) {
    if LIVE.with(|l| l.remove(&id(r))).is_some() {
        drop(unsafe { Box::from_raw(r as *const T as *mut T) });
    }
}

fn get<T>(h: usize, kind: usize) -> Option<&'static T> {
    LIVE.with(|l| l.get(&h) == Some(&kind)).then(|| unsafe { &*(h as *const T) })
}

pub fn env(h: usize) -> Option<&'static Env> {
    get(h, H_ENV)
}

pub fn dbc(h: usize) -> Option<&'static Dbc> {
    get(h, H_DBC)
}

pub fn stmt(h: usize) -> Option<&'static Stmt> {
    get(h, H_STMT)
}

pub fn desc(h: usize) -> Option<&'static Desc> {
    get(h, H_DESC)
}

/// The diagnostics of a handle, and where the driver's are: (the diag,
/// driver, kind, the driver's handle, the program's ODBC version).
pub fn diag_of(kind: usize, h: usize) -> Option<diag::Src> {
    let s = |diag, drv, dh, env: &Env| diag::Src { diag, drv, kind, h: dh, ver: env.ver.get() };
    Some(match kind {
        H_ENV => env(h).map(|e| s(&e.diag, None, 0, e))?,
        H_DBC => dbc(h).map(|d| s(&d.diag, d.drv.get(), d.h.get(), d.env))?,
        H_STMT => stmt(h).map(|t| s(&t.diag, Some(t.drv), t.h, t.dbc.env))?,
        H_DESC => desc(h).map(|d| s(&d.diag, Some(d.drv), d.h, d.dbc.env))?,
        _ => return None,
    })
}

fn new_env(ver: usize) -> usize {
    id(live(
        H_ENV,
        Env {
            diag: Diag::new(),
            ver: Cell::new(ver),
            pooling: Cell::new(0),
            cp_match: Cell::new(0),
            dbcs: Global::new(Vec::new()),
            drivers: Global::new(Vec::new()),
            dsns: Global::new(Vec::new()),
            drvs: Global::new(Vec::new()),
        },
    ))
}

fn alloc(kind: usize, parent: usize, out: usize, ver: usize) -> Ret {
    put(out, 0usize);
    match kind {
        H_ENV => {
            if out == 0 {
                return ERROR;
            }
            put(out, new_env(ver));
            SUCCESS
        }
        H_DBC => {
            let Some(e) = env(parent) else { return INVALID_HANDLE };
            e.diag.clear();
            if e.ver.get() == 0 {
                return e.diag.post("HY010");
            }
            if out == 0 {
                return e.diag.post("HY009");
            }
            let d = live(
                H_DBC,
                Dbc {
                    diag: Diag::new(),
                    env: e,
                    drv: Cell::new(None),
                    h: Cell::new(0),
                    link: Cell::new(Link::Off),
                    attrs: Global::new(Vec::new()),
                    stmts: Global::new(Vec::new()),
                    descs: Global::new(Vec::new()),
                    cursors: Cell::new(2),
                    trace: Cell::new(0),
                    trace_file: Global::new(Vec::new()),
                    ansi: Cell::new(false),
                },
            );
            e.dbcs.with(|l| l.push(d));
            put(out, id(d));
            SUCCESS
        }
        H_STMT | H_DESC => {
            let Some(d) = dbc(parent) else { return INVALID_HANDLE };
            d.diag.clear();
            let (Some(drv), Link::On) = (d.drv.get(), d.link.get()) else { return d.diag.post("08003") };
            if out == 0 {
                return d.diag.post("HY009");
            }
            if kind == H_DESC && !drv.v3 {
                return d.diag.post("IM001");
            }
            let mut h = 0usize;
            let r = if drv.v3 {
                drv.call(driver::ALLOC_HANDLE, &[kind, d.h.get(), &mut h as *mut usize as usize])
            } else {
                drv.call(driver::ALLOC_STMT, &[d.h.get(), &mut h as *mut usize as usize])
            };
            d.diag.from_driver(r);
            if !ok(r) {
                return r;
            }
            put(out, if kind == H_STMT { new_stmt(d, drv, h) } else { new_desc(d, drv, h, 0) });
            r
        }
        _ => {
            // SQL_HANDLE_...: none such. The parent's diagnostics say so.
            let Some(s) = diag_of(H_ENV, parent).or_else(|| diag_of(H_DBC, parent)) else { return INVALID_HANDLE };
            s.diag.clear();
            s.diag.post("HY092")
        }
    }
}

fn new_stmt(d: &'static Dbc, drv: &'static Driver, h: usize) -> usize {
    let s = live(
        H_STMT,
        Stmt {
            diag: Diag::new(),
            dbc: d,
            drv,
            h,
            run: Cell::new(Run::No),
            prepared: Cell::new(false),
            cur: Cell::new(Cur::No),
            need: Cell::new(0),
            busy: Cell::new(0),
            keep: Global::new(Vec::new()),
            rows: Cell::new(Rows { array: 1, status: 0, fetched: 0, bookmark: 0, params: 1, processed: 0 }),
        },
    );
    d.stmts.with(|l| l.push(s));
    id(s)
}

fn new_desc(d: &'static Dbc, drv: &'static Driver, h: usize, of: usize) -> usize {
    let x = live(H_DESC, Desc { diag: Diag::new(), dbc: d, drv, h, of });
    d.descs.with(|l| l.push(x));
    id(x)
}

/// The program's handle for the driver's descriptor `h`, which a
/// statement uses: one it made, else one of the statement's own.
pub fn desc_for(s: &Stmt, h: usize) -> usize {
    if h == 0 {
        return 0;
    }
    let d = s.dbc;
    match d.descs.with(|l| l.iter().copied().find(|x| x.h == h)) {
        Some(x) => id(x),
        None => new_desc(d, s.drv, h, id(s)),
    }
}

/// Drop what belongs to a connection that has ended (the driver has
/// freed its own).
pub fn forget(d: &Dbc) {
    for s in d.stmts.with(core::mem::take) {
        dead(s);
    }
    for x in d.descs.with(core::mem::take) {
        dead(x);
    }
}

pub fn free(kind: usize, h: usize) -> Ret {
    match kind {
        H_ENV => {
            let Some(e) = env(h) else { return INVALID_HANDLE };
            e.diag.clear();
            if e.dbcs.with(|l| !l.is_empty()) {
                return e.diag.post("HY010");
            }
            for d in e.drivers.with(core::mem::take) {
                d.release();
            }
            dead(e);
            SUCCESS
        }
        H_DBC => {
            let Some(d) = dbc(h) else { return INVALID_HANDLE };
            d.diag.clear();
            if d.link.get() != Link::Off {
                return d.diag.post("HY010");
            }
            d.env.dbcs.with(|l| l.retain(|x| id(*x) != h));
            dead(d);
            SUCCESS
        }
        H_STMT => {
            let Some(s) = stmt(h) else { return INVALID_HANDLE };
            s.diag.clear();
            if s.busy.get() != 0 {
                return s.diag.post("HY010");
            }
            // SQL_DROP
            let r = if s.drv.v3 { s.drv.call(driver::FREE_HANDLE, &[H_STMT, s.h]) } else { s.drv.call(driver::FREE_STMT, &[s.h, 1]) };
            if !ok(r) {
                s.diag.from_driver(r);
                return r;
            }
            let d = s.dbc;
            for x in d.descs.with(|l| {
                let (own, rest) = core::mem::take(l).into_iter().partition(|x: &&Desc| x.of == h);
                *l = rest;
                let own: Vec<&'static Desc> = own;
                own
            }) {
                dead(x);
            }
            d.stmts.with(|l| l.retain(|x| id(*x) != h));
            dead(s);
            SUCCESS
        }
        H_DESC => {
            let Some(x) = desc(h) else { return INVALID_HANDLE };
            x.diag.clear();
            if x.of != 0 {
                return x.diag.post("HY017");
            }
            let r = x.drv.call(driver::FREE_HANDLE, &[H_DESC, x.h]);
            if !ok(r) {
                x.diag.from_driver(r);
                return r;
            }
            x.dbc.descs.with(|l| l.retain(|y| id(*y) != h));
            dead(x);
            SUCCESS
        }
        _ => INVALID_HANDLE,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLAllocHandle(kind: i16, parent: usize, out: usize) -> Ret {
    driver::told("SQLAllocHandle", alloc(kind as usize, parent, out, 0))
}

/// ODBC 3's headers map SQLAllocHandle to this with ODBC_STD: the
/// environment's version is 3 at once.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLAllocHandleStd(kind: i16, parent: usize, out: usize) -> Ret {
    driver::told("SQLAllocHandleStd", alloc(kind as usize, parent, out, 3))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLAllocEnv(out: usize) -> Ret {
    driver::told("SQLAllocEnv", alloc(H_ENV, 0, out, 2))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLAllocConnect(env: usize, out: usize) -> Ret {
    driver::told("SQLAllocConnect", alloc(H_DBC, env, out, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLAllocStmt(dbc: usize, out: usize) -> Ret {
    driver::told("SQLAllocStmt", alloc(H_STMT, dbc, out, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFreeHandle(kind: i16, h: usize) -> Ret {
    driver::told("SQLFreeHandle", free(kind as usize, h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFreeEnv(h: usize) -> Ret {
    driver::told("SQLFreeEnv", free(H_ENV, h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFreeConnect(h: usize) -> Ret {
    driver::told("SQLFreeConnect", free(H_DBC, h))
}

// ---- The environment's attributes ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetEnvAttr(h: usize, attr: i32, val: usize, _len: i32) -> Ret {
    // SQL_ATTR_CONNECTION_POOLING for the process: no pooling here.
    if h == 0 && attr == 201 {
        return SUCCESS;
    }
    let Some(e) = env(h) else { return INVALID_HANDLE };
    e.diag.clear();
    let r = match attr {
        200 if e.dbcs.with(|l| !l.is_empty()) => e.diag.post("HY010"),
        200 if matches!(val, 2 | 3 | 380) => {
            for d in e.drivers.with(core::mem::take) {
                d.release();
            }
            e.ver.set(val);
            SUCCESS
        }
        200 => e.diag.post("HY024"),
        201 => {
            e.pooling.set(val);
            SUCCESS
        }
        202 => {
            e.cp_match.set(val);
            SUCCESS
        }
        // SQL_ATTR_OUTPUT_NTS: always on.
        10001 if val == 1 => SUCCESS,
        10001 => e.diag.post("HYC00"),
        _ => e.diag.post("HY092"),
    };
    driver::told("SQLSetEnvAttr", r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetEnvAttr(h: usize, attr: i32, val: usize, _cap: i32, len: usize) -> Ret {
    let Some(e) = env(h) else { return INVALID_HANDLE };
    e.diag.clear();
    let v = match attr {
        200 => e.ver.get(),
        201 => e.pooling.get(),
        202 => e.cp_match.get(),
        10001 => 1,
        _ => return e.diag.post("HY092"),
    };
    // (An SQLINTEGER in Win64 too.)
    put(val, v as u32);
    put(len, 4u32);
    SUCCESS
}
