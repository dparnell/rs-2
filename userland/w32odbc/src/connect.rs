//! Connections: data sources and drivers, SQLConnect, SQLDriverConnect
//! and SQLBrowseConnect, the connection's attributes, SQLGetInfo and
//! SQLGetFunctions, transactions.

use alloc::vec::Vec;

use crate::conv::{give, text, Enc, In, Out, Unit};
use crate::diag::driver_records;
use crate::driver::{self, told, Driver, FUNCS};
use crate::handles::{self, Attr, Dbc, Env, Link};
use crate::util::*;
use crate::*;

unsafe extern "stdcall" {
    #[link_name = "W32ODBCP.Rs2OdbcPickDsn"]
    fn Rs2OdbcPickDsn(hwnd: usize, buf: *mut u16) -> i32;
    #[link_name = "W32ODBCP.SQLReadFileDSNW"]
    fn SQLReadFileDSNW(file: *const u16, app: *const u16, key: *const u16, buf: *mut u16, cap: u16, len: *mut u16) -> i32;
    #[link_name = "W32ODBCP.SQLWriteFileDSNW"]
    fn SQLWriteFileDSNW(file: *const u16, app: *const u16, key: *const u16, val: *const u16) -> i32;
}

// ---- What there is to connect to ----

/// SQL_FETCH_...
const FETCH_NEXT: u16 = 1;
const FETCH_FIRST: u16 = 2;
const FETCH_FIRST_USER: u16 = 31;
const FETCH_FIRST_SYSTEM: u16 = 32;

fn sources(e: Enc, h: usize, dir: u16, name: usize, cap: i16, len: usize, desc: usize, dcap: i16, dlen: usize) -> Ret {
    let Some(env) = handles::env(h) else { return INVALID_HANDLE };
    env.diag.clear();
    if env.ver.get() == 0 {
        return env.diag.post("HY010");
    }
    if cap < 0 || dcap < 0 {
        return env.diag.post("HY090");
    }
    let scope = match dir {
        FETCH_FIRST => Some(BOTH),
        FETCH_FIRST_USER => Some(USER),
        FETCH_FIRST_SYSTEM => Some(SYSTEM),
        FETCH_NEXT => None,
        _ => return env.diag.post("HY103"),
    };
    if let Some(s) = scope {
        let l = data_sources(s);
        env.dsns.with(|d| *d = l);
    }
    let Some((n, d)) = env.dsns.with(|d| (!d.is_empty()).then(|| d.remove(0))) else { return NO_DATA };
    let a = give(e, Unit::Chars, &n, name, cap as i32, len, false);
    let b = give(e, Unit::Chars, &d, desc, dcap as i32, dlen, false);
    if a || b { env.diag.info("01004") } else { SUCCESS }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDataSources(h: usize, dir: u16, name: usize, cap: i16, len: usize, desc: usize, dcap: i16, dlen: usize) -> Ret {
    told("SQLDataSources", sources(Enc::A, h, dir, name, cap, len, desc, dcap, dlen))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDataSourcesW(h: usize, dir: u16, name: usize, cap: i16, len: usize, desc: usize, dcap: i16, dlen: usize) -> Ret {
    told("SQLDataSourcesW", sources(Enc::W, h, dir, name, cap, len, desc, dcap, dlen))
}

fn installed(e: Enc, h: usize, dir: u16, name: usize, cap: i16, len: usize, attrs: usize, acap: i16, alen: usize) -> Ret {
    let Some(env) = handles::env(h) else { return INVALID_HANDLE };
    env.diag.clear();
    if env.ver.get() == 0 {
        return env.diag.post("HY010");
    }
    if cap < 0 || acap < 0 {
        return env.diag.post("HY090");
    }
    match dir {
        FETCH_FIRST => {
            let l = drivers();
            env.drvs.with(|d| *d = l);
        }
        FETCH_NEXT => {}
        _ => return env.diag.post("HY103"),
    }
    let Some(n) = env.drvs.with(|d| (!d.is_empty()).then(|| d.remove(0))) else { return NO_DATA };
    // "Keyword=value" strings, each with a NUL, then one more.
    let f = odbcinst_ini();
    let mut l = Vec::new();
    for k in entries(BOTH, &f, &n) {
        l.extend_from_slice(&k);
        l.push(b'=' as u16);
        l.extend(get(BOTH, &f, &n, &k).unwrap_or_default());
        l.push(0);
    }
    let a = give(e, Unit::Chars, &n, name, cap as i32, len, false);
    let b = give(e, Unit::Chars, &l, attrs, acap as i32, alen, false);
    if a || b { env.diag.info("01004") } else { SUCCESS }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDrivers(h: usize, dir: u16, name: usize, cap: i16, len: usize, attrs: usize, acap: i16, alen: usize) -> Ret {
    told("SQLDrivers", installed(Enc::A, h, dir, name, cap, len, attrs, acap, alen))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDriversW(h: usize, dir: u16, name: usize, cap: i16, len: usize, attrs: usize, acap: i16, alen: usize) -> Ret {
    told("SQLDriversW", installed(Enc::W, h, dir, name, cap, len, attrs, acap, alen))
}

/// The DLL of a data source's driver: the one in its section, else of
/// the driver its list names; the "Default" data source's when there is
/// no such one.
fn dll_of_dsn(dsn: &[u16]) -> Option<W> {
    let (f, i) = (odbc_ini(), odbcinst_ini());
    let one = |n: &[u16]| {
        get(BOTH, &f, n, &w("Driver")).filter(|d| !d.is_empty()).or_else(|| {
            let drv = get(BOTH, &f, &w("ODBC Data Sources"), n)?;
            get(BOTH, &i, &drv, &w("Driver"))
        })
    };
    one(dsn).or_else(|| one(&w("Default")))
}

// ---- The driver's side of a connection ----

/// Load the driver at `path` for the connection, and make its
/// environment and connection.
fn attach(d: &'static Dbc, path: &[u16]) -> Result<&'static Driver, Ret> {
    let e: &Env = d.env;
    let drv = match e.drivers.with(|l| l.iter().copied().find(|x| same(&x.path, path))) {
        Some(x) => x,
        None => match Driver::load(path) {
            Ok(x) => {
                e.drivers.with(|l| l.push(x));
                x
            }
            Err(err) => {
                log(format_args!("odbc32: driver {} does not load (error {err})", show(path)));
                return Err(d.diag.post_more("IM003", &alloc::format!(" due to system error {err} ({})", show(path))));
            }
        },
    };
    d.drv.set(Some(drv));
    if drv.env.get() == 0 {
        let mut h = 0usize;
        let out = &mut h as *mut usize as usize;
        let r = if drv.v3 { drv.call(driver::ALLOC_HANDLE, &[H_ENV, 0, out]) } else { drv.call(driver::ALLOC_ENV, &[out]) };
        if !ok(r) {
            return Err(d.diag.post("IM004"));
        }
        if drv.v3 && drv.has(driver::SET_ENV_ATTR) {
            // SQL_ATTR_ODBC_VERSION; a driver from before 3.8 takes 3.
            let r = drv.call(driver::SET_ENV_ATTR, &[h, 200, e.ver.get(), 0]);
            if !ok(r) && e.ver.get() > 3 {
                drv.call(driver::SET_ENV_ATTR, &[h, 200, 3, 0]);
            }
        }
        drv.env.set(h);
    }
    let mut h = 0usize;
    let out = &mut h as *mut usize as usize;
    let r = if drv.v3 { drv.call(driver::ALLOC_HANDLE, &[H_DBC, drv.env.get(), out]) } else { drv.call(driver::ALLOC_CONNECT, &[drv.env.get(), out]) };
    if !ok(r) {
        for x in driver_records(drv, H_ENV, drv.env.get()) {
            d.diag.push(x);
        }
        return Err(d.diag.post("IM005"));
    }
    d.h.set(h);
    if d.ansi.get() && drv.v3 && drv.unicode && drv.has(driver::SET_CONNECT_ATTR) {
        // SQL_ATTR_ANSI_APP, SQL_AA_TRUE: for the driver's information.
        drv.call(driver::SET_CONNECT_ATTR, &[h, 115, 1, 0]);
    }
    Ok(drv)
}

/// Set on the driver's connection what the program set before there was
/// one. A failure is a warning, IM006, when the connection is made.
fn apply(d: &Dbc, drv: &Driver) -> bool {
    d.attrs.with(core::mem::take).iter().fold(true, |good, a| good & ok(set_attr(d, drv, a)))
}

fn set_attr(d: &Dbc, drv: &Driver, a: &Attr) -> Ret {
    let f = if drv.v3 { driver::SET_CONNECT_ATTR } else { driver::SET_CONNECT_OPTION };
    let s = a.text.as_ref().map(|t| In::of(t, drv.enc(f), true, Unit::Bytes));
    let (p, len) = s.as_ref().map_or((a.val, a.len), |s| (s.p, s.len));
    if drv.v3 { drv.call(f, &[d.h.get(), a.id as usize, p, len as usize]) } else { drv.call(f, &[d.h.get(), a.id as usize, p]) }
}

/// The driver's side gone again (a connection that failed or ended); its
/// records are kept here first.
fn detach(d: &Dbc, keep: bool) {
    let h = d.h.replace(0);
    if let Some(drv) = d.drv.get().filter(|_| h != 0) {
        if keep {
            for r in driver_records(drv, H_DBC, h) {
                d.diag.push(r);
            }
        }
        if drv.v3 {
            drv.call(driver::FREE_HANDLE, &[H_DBC, h]);
        } else {
            drv.call(driver::FREE_CONNECT, &[h]);
        }
    }
    d.link.set(Link::Off);
}

/// The driver's answer to a connecting call.
fn settle(d: &Dbc, r: Ret, attrs: bool) -> Ret {
    match r {
        SUCCESS | INFO => {
            d.link.set(Link::On);
            d.diag.from_driver(r);
            if attrs { r } else { d.diag.info("IM006") }
        }
        NEED_DATA => {
            d.link.set(Link::Browsing);
            d.diag.from_driver(r)
        }
        _ => {
            detach(d, true);
            d.diag.set_ret(r);
            r
        }
    }
}

fn start(h: usize, e: Enc, browsing: bool) -> Result<&'static Dbc, Ret> {
    let d = handles::dbc(h).ok_or(INVALID_HANDLE)?;
    d.diag.clear();
    match d.link.get() {
        Link::On => return Err(d.diag.post("08002")),
        Link::Browsing if !browsing => return Err(d.diag.post("HY010")),
        _ => {}
    }
    d.ansi.set(e == Enc::A);
    Ok(d)
}

fn connect(e: Enc, h: usize, dsn: [usize; 2], uid: [usize; 2], pwd: [usize; 2]) -> Ret {
    let d = match start(h, e, false) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let len = |x: [usize; 2]| x[1] as i32;
    let Ok(name) = text(e, dsn[0], len(dsn), Unit::Chars) else { return d.diag.post("HY090") };
    let name = name.unwrap_or_default();
    if name.len() > 32 {
        return d.diag.post("IM010");
    }
    let Some(path) = dll_of_dsn(&name) else { return d.diag.post("IM002") };
    let drv = match attach(d, &path) {
        Ok(x) => x,
        Err(r) => {
            detach(d, false);
            return r;
        }
    };
    let attrs = apply(d, drv);
    if !drv.has(driver::CONNECT) {
        detach(d, false);
        return d.diag.post("IM001");
    }
    let to = drv.enc(driver::CONNECT);
    let mut args = alloc::vec![d.h.get()];
    let mut keep = Vec::new();
    for s in [dsn, uid, pwd] {
        match In::new(e, to, s[0], len(s), Unit::Chars) {
            Ok(i) => {
                args.extend_from_slice(&[i.p, i.len as usize]);
                keep.push(i);
            }
            Err(()) => {
                detach(d, false);
                return d.diag.post("HY090");
            }
        }
    }
    settle(d, drv.call(driver::CONNECT, &args), attrs)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLConnect(h: usize, dsn: usize, n: i16, uid: usize, un: i16, pwd: usize, pn: i16) -> Ret {
    told("SQLConnect", connect(Enc::A, h, [dsn, n as i32 as usize], [uid, un as i32 as usize], [pwd, pn as i32 as usize]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLConnectW(h: usize, dsn: usize, n: i16, uid: usize, un: i16, pwd: usize, pn: i16) -> Ret {
    told("SQLConnectW", connect(Enc::W, h, [dsn, n as i32 as usize], [uid, un as i32 as usize], [pwd, pn as i32 as usize]))
}

/// "KEY=value;", the value in braces when it needs them.
fn pair(out: &mut W, k: &[u16], v: &[u16]) {
    out.extend_from_slice(k);
    out.push(b'=' as u16);
    let brace = !v.is_empty() && (v[0] == 0x20 || v[v.len() - 1] == 0x20 || v.iter().any(|&c| c < 0x80 && b"[]{}(),;?*=!@".contains(&(c as u8))));
    if brace {
        out.push(b'{' as u16);
        for &c in v {
            out.push(c);
            if c == b'}' as u16 {
                out.push(c);
            }
        }
        out.push(b'}' as u16);
    } else {
        out.extend_from_slice(v);
    }
    out.push(b';' as u16);
}

/// The connection string with a file data source's keywords: the
/// program's own come first and stand.
fn with_file(d: &Dbc, p: &[(W, W)], file: &[u16]) -> Result<W, Ret> {
    let mut b = alloc::vec![0u16; 0x4000];
    let mut n = 0u16;
    if unsafe { SQLReadFileDSNW(z(file).as_ptr(), z(&w("ODBC")).as_ptr(), core::ptr::null(), b.as_mut_ptr(), 0x4000, &mut n) } == 0 {
        return Err(d.diag.post_more("IM014", &alloc::format!(" ({})", show(file))));
    }
    let mut out = Vec::new();
    for (k, v) in p.iter().filter(|(k, _)| !is(k, "FILEDSN")) {
        pair(&mut out, k, v);
    }
    for l in b[..n as usize].split(|&c| c == 0) {
        if let Some(e) = l.iter().position(|&c| c == b'=' as u16) {
            let k = &l[..e];
            // DSN and DRIVER are one another's alternatives.
            let alt = |x: &[u16]| is(x, "DSN") || is(x, "DRIVER");
            if !p.iter().any(|(q, _)| same(q, k) || (alt(q) && alt(k))) {
                pair(&mut out, k, &l[e + 1..]);
            }
        }
    }
    Ok(out)
}

/// SQLDriverConnect's completions.
const NOPROMPT: u16 = 0;
const PROMPT: u16 = 2;

/// Find the driver a connection string names; the string may gain the
/// data source the user picks (`Picked`) or a file's keywords.
fn resolve(d: &'static Dbc, given: &mut Option<W>, hwnd: usize, completion: u16) -> Result<W, Ret> {
    let s = given.clone().unwrap_or_default();
    let mut p = pairs(&s);
    let alt = |x: &[u16]| is(x, "DSN") || is(x, "DRIVER") || is(x, "FILEDSN");
    if let Some((_, f)) = p.iter().find(|(k, _)| alt(k)).filter(|(k, _)| is(k, "FILEDSN")) {
        let f = f.clone();
        let t = with_file(d, &p, &f)?;
        p = pairs(&t);
        *given = Some(t);
    }
    let first = p.iter().find(|(k, _)| is(k, "DSN") || is(k, "DRIVER"));
    if let Some((_, v)) = first.filter(|(k, _)| is(k, "DRIVER")) {
        if v.is_empty() {
            return Err(d.diag.post("IM012"));
        }
        // (A path: an installed driver's DLL by itself.)
        let i = odbcinst_ini();
        return match get(BOTH, &i, v, &w("Driver")).filter(|x| !x.is_empty()) {
            Some(x) => Ok(x),
            None if v.contains(&(b'\\' as u16)) => Ok(v.clone()),
            None => Err(d.diag.post("IM002")),
        };
    }
    let name = first.map(|(_, v)| v.clone()).unwrap_or_default();
    if name.len() > 32 {
        return Err(d.diag.post("IM010"));
    }
    if completion != NOPROMPT && (name.is_empty() || completion == PROMPT) {
        if hwnd == 0 && completion == PROMPT {
            return Err(d.diag.post("IM008"));
        }
        if name.is_empty() {
            let mut b = [0u16; 33];
            if unsafe { Rs2OdbcPickDsn(hwnd, b.as_mut_ptr()) } == 0 {
                return Err(NO_DATA);
            }
            let dsn = from_w(b.as_ptr()).unwrap_or_default();
            let mut t = Vec::new();
            pair(&mut t, &w("DSN"), &dsn);
            for (k, v) in p.iter().filter(|(k, _)| !is(k, "DSN")) {
                pair(&mut t, k, v);
            }
            *given = Some(t);
            return dll_of_dsn(&dsn).ok_or_else(|| d.diag.post("IM002"));
        }
    }
    dll_of_dsn(&name).ok_or_else(|| d.diag.post("IM002"))
}

/// SQLDriverConnect, and SQLBrowseConnect (`completion` None).
fn with_string(e: Enc, h: usize, hwnd: usize, s: usize, n: i16, out: usize, cap: i16, len: usize, completion: Option<u16>) -> Ret {
    let browse = completion.is_none();
    let d = match start(h, e, browse) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let f = if browse { driver::BROWSE_CONNECT } else { driver::DRIVER_CONNECT };
    let Ok(mut given) = text(e, s, n as i32, Unit::Chars) else { return d.diag.post("HY090") };
    if cap < 0 {
        return d.diag.post("HY090");
    }
    if completion.is_some_and(|c| c > 3) {
        return d.diag.post("HY110");
    }
    let mut attrs = true;
    let before = given.clone();
    if d.link.get() == Link::Off {
        let path = match resolve(d, &mut given, hwnd, completion.unwrap_or(NOPROMPT)) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let drv = match attach(d, &path) {
            Ok(x) => x,
            Err(r) => {
                detach(d, false);
                return r;
            }
        };
        attrs = apply(d, drv);
    }
    let Some(drv) = d.drv.get() else { return ERROR };
    if !drv.has(f) {
        if browse || !drv.has(driver::CONNECT) {
            detach(d, false);
            return d.diag.post("IM001");
        }
        // A core driver: SQLConnect with the string's DSN, UID and PWD.
        let t = given.unwrap_or_default();
        let p = pairs(&t);
        let to = drv.enc(driver::CONNECT);
        let part = |k| In::of(value(&p, k).map_or(&[], |v| v), to, true, Unit::Chars);
        let (a, b, c) = (part("DSN"), part("UID"), part("PWD"));
        let r = drv.call(driver::CONNECT, &[d.h.get(), a.p, a.len as usize, b.p, b.len as usize, c.p, c.len as usize]);
        let r = settle(d, r, attrs);
        if ok(r) && give(e, Unit::Chars, &t, out, cap as i32, len, false) {
            return d.diag.info("01004");
        }
        return r;
    }
    let to = drv.enc(f);
    // The program's own string when nothing was added to it.
    let i = if given == before { In::new(e, to, s, n as i32, Unit::Chars).unwrap_or_else(|_| In::of(&[], to, true, Unit::Chars)) } else { In::of(&given.clone().unwrap_or_default(), to, true, Unit::Chars) };
    let mut o = Out::new(e, to, Unit::Chars, out, cap as i32, len, false);
    let a = o.args();
    let r = match completion {
        Some(c) => drv.call(f, &[d.h.get(), hwnd, i.p, i.len as usize, a[0], a[1], a[2], c as usize]),
        None => drv.call(f, &[d.h.get(), i.p, i.len as usize, a[0], a[1], a[2]]),
    };
    let r = settle(d, r, attrs);
    let r = o.done(r, &d.diag);
    if ok(r) {
        let p = pairs(&given.unwrap_or_default());
        if let Some(file) = value(&p, "SAVEFILE") {
            save(&p, file, &drv.path);
        }
    }
    r
}

/// SAVEFILE=: the keywords (not the password) as a file data source.
fn save(p: &[(W, W)], file: &[u16], path: &[u16]) {
    let put = |k: &[u16], v: &[u16]| unsafe { SQLWriteFileDSNW(z(file).as_ptr(), z(&w("ODBC")).as_ptr(), z(k).as_ptr(), z(v).as_ptr()) };
    if value(p, "DRIVER").is_none() {
        // The data source's driver by its description.
        let i = odbcinst_ini();
        if let Some(n) = drivers().iter().find(|n| get(BOTH, &i, n, &w("Driver")).is_some_and(|x| same(&x, path))) {
            put(&w("DRIVER"), n);
        }
    }
    for (k, v) in p.iter().filter(|(k, _)| !is(k, "PWD") && !is(k, "SAVEFILE") && !is(k, "DSN")) {
        put(k, v);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDriverConnect(h: usize, hwnd: usize, s: usize, n: i16, out: usize, cap: i16, len: usize, completion: u16) -> Ret {
    told("SQLDriverConnect", with_string(Enc::A, h, hwnd, s, n, out, cap, len, Some(completion)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDriverConnectW(h: usize, hwnd: usize, s: usize, n: i16, out: usize, cap: i16, len: usize, completion: u16) -> Ret {
    told("SQLDriverConnectW", with_string(Enc::W, h, hwnd, s, n, out, cap, len, Some(completion)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBrowseConnect(h: usize, s: usize, n: i16, out: usize, cap: i16, len: usize) -> Ret {
    told("SQLBrowseConnect", with_string(Enc::A, h, 0, s, n, out, cap, len, None))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBrowseConnectW(h: usize, s: usize, n: i16, out: usize, cap: i16, len: usize) -> Ret {
    told("SQLBrowseConnectW", with_string(Enc::W, h, 0, s, n, out, cap, len, None))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDisconnect(h: usize) -> Ret {
    let Some(d) = handles::dbc(h) else { return INVALID_HANDLE };
    d.diag.clear();
    if d.link.get() == Link::Off {
        return d.diag.post("08003");
    }
    if d.stmts.with(|l| l.iter().any(|s| s.busy.get() != 0 || s.need.get() != 0)) {
        return d.diag.post("HY010");
    }
    let Some(drv) = d.drv.get() else { return ERROR };
    let r = drv.call(driver::DISCONNECT, &[d.h.get()]);
    d.diag.from_driver(r);
    if ok(r) {
        handles::forget(d);
        detach(d, r == INFO);
        d.diag.set_ret(r);
    }
    told("SQLDisconnect", r)
}

/// A connected connection and its driver.
fn connected(h: usize) -> Result<(&'static Dbc, &'static Driver), Ret> {
    let d = handles::dbc(h).ok_or(INVALID_HANDLE)?;
    d.diag.clear();
    match (d.drv.get(), d.link.get()) {
        (Some(drv), Link::On) => Ok((d, drv)),
        _ => Err(d.diag.post("08003")),
    }
}

// ---- Transactions ----

fn end(d: &Dbc, drv: &Driver, how: i16) -> Ret {
    let r = if drv.v3 {
        drv.call(driver::END_TRAN, &[H_DBC, d.h.get(), how as usize])
    } else {
        drv.call(driver::TRANSACT, &[0, d.h.get(), how as usize])
    };
    d.diag.from_driver(r);
    if ok(r) {
        // Whether cursors outlive it is the driver's to say.
        d.stmts.with(|l| l.iter().filter(|s| s.cur.get() == handles::Cur::Open).for_each(|s| s.cur.set(handles::Cur::Maybe)));
    }
    r
}

fn end_tran(kind: usize, h: usize, how: i16) -> Ret {
    if kind == H_DBC {
        return match connected(h) {
            Ok((d, _)) if !(0..=1).contains(&how) => d.diag.post("HY012"),
            Ok((d, drv)) => end(d, drv, how),
            Err(r) => r,
        };
    }
    if kind != H_ENV {
        let Some(s) = handles::diag_of(kind, h) else { return INVALID_HANDLE };
        s.diag.clear();
        return s.diag.post("HY092");
    }
    let Some(e) = handles::env(h) else { return INVALID_HANDLE };
    e.diag.clear();
    if !(0..=1).contains(&how) {
        return e.diag.post("HY012");
    }
    let mut all = SUCCESS;
    for d in e.dbcs.with(|l| l.clone()) {
        if let (Some(drv), Link::On) = (d.drv.get(), d.link.get()) {
            let r = end(d, drv, how);
            if r != SUCCESS {
                for x in driver_records(drv, H_DBC, d.h.get()) {
                    e.diag.push(x);
                }
                if all != ERROR {
                    all = if ok(r) { INFO } else { ERROR };
                }
            }
        }
    }
    e.diag.set_ret(all);
    all
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLEndTran(kind: i16, h: usize, how: i16) -> Ret {
    told("SQLEndTran", end_tran(kind as usize, h, how))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLTransact(henv: usize, hdbc: usize, how: u16) -> Ret {
    told("SQLTransact", if hdbc != 0 { end_tran(H_DBC, hdbc, how as i16) } else { end_tran(H_ENV, henv, how as i16) })
}

// ---- Attributes ----

const ODBC_CURSORS: i32 = 110;
const TRACE: i32 = 104;
const TRACE_FILE: i32 = 105;
const TRANSLATE_LIB: i32 = 106;
const CURRENT_CATALOG: i32 = 109;

/// Whether an attribute's value is a string: the standard ones that are,
/// and a driver's own given a string's length.
fn is_text(id: i32, len: i32) -> bool {
    match id {
        TRACE_FILE | TRANSLATE_LIB | CURRENT_CATALOG => true,
        // The standard ones, and the statement's.
        -2..=200 | 1207..=1209 | 10000..=10014 => false,
        _ => len == NTS || len > 0,
    }
}

/// Whether an attribute is as wide as a pointer: SQL_ATTR_ASYNC_ENABLE,
/// _ODBC_CURSORS, _QUIET_MODE and _ENLIST_IN_DTC. The other numbers are
/// SQLUINTEGERs.
fn long(id: i32) -> bool {
    matches!(id, 4 | ODBC_CURSORS | 111 | 1207)
}

fn set_connect(e: Enc, h: usize, id: i32, val: usize, len: i32) -> Ret {
    let Some(d) = handles::dbc(h) else { return INVALID_HANDLE };
    d.diag.clear();
    let string = is_text(id, len);
    let t = if string {
        match text(e, val, len, Unit::Bytes) {
            Ok(t) => t,
            Err(()) => return d.diag.post("HY090"),
        }
    } else {
        None
    };
    match id {
        ODBC_CURSORS if d.link.get() != Link::Off => return d.diag.post("08002"),
        ODBC_CURSORS if val > 2 => return d.diag.post("HY024"),
        // The cursor library is not here: the driver's cursors, whatever
        // is asked for.
        ODBC_CURSORS => {
            d.cursors.set(val);
            return SUCCESS;
        }
        TRACE => {
            d.trace.set(val);
            return SUCCESS;
        }
        TRACE_FILE => {
            d.trace_file.with(|f| *f = t.unwrap_or_default());
            return SUCCESS;
        }
        _ => {}
    }
    let a = Attr { id, val, text: t, len };
    let drv = match (d.drv.get(), d.link.get()) {
        (Some(drv), Link::On) => drv,
        _ if id == TRANSLATE_LIB || id == 107 => return d.diag.post("08003"),
        _ => {
            d.attrs.with(|l| {
                l.retain(|x| x.id != id);
                l.push(a);
            });
            return SUCCESS;
        }
    };
    let f = if drv.v3 { driver::SET_CONNECT_ATTR } else { driver::SET_CONNECT_OPTION };
    if !drv.has(f) {
        return d.diag.post("IM001");
    }
    // A string in the driver's own characters: as the program gave it.
    let r = if string && drv.v3 && drv.enc(f) == e {
        drv.call(f, &[d.h.get(), id as usize, val, len as usize])
    } else {
        set_attr(d, drv, &a)
    };
    d.diag.from_driver(r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetConnectAttr(h: usize, id: i32, val: usize, len: i32) -> Ret {
    told("SQLSetConnectAttr", set_connect(Enc::A, h, id, val, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetConnectAttrW(h: usize, id: i32, val: usize, len: i32) -> Ret {
    told("SQLSetConnectAttrW", set_connect(Enc::W, h, id, val, len))
}

/// ODBC 2's options have no length: a string's is SQL_NTS.
fn option_len(id: u16) -> i32 {
    if is_text(id as i32, 0) { NTS } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetConnectOption(h: usize, id: u16, val: usize) -> Ret {
    told("SQLSetConnectOption", set_connect(Enc::A, h, id as i32, val, option_len(id)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetConnectOptionW(h: usize, id: u16, val: usize) -> Ret {
    told("SQLSetConnectOptionW", set_connect(Enc::W, h, id as i32, val, option_len(id)))
}

fn get_connect(e: Enc, h: usize, id: i32, val: usize, cap: i32, len: usize) -> Ret {
    let Some(d) = handles::dbc(h) else { return INVALID_HANDLE };
    d.diag.clear();
    let number = |v: usize| {
        if long(id) { put(val, v) } else { put(val, v as u32) };
        put(len, if long(id) { size_of::<usize>() as u32 } else { 4 });
        SUCCESS
    };
    let string = |t: &[u16]| if give(e, Unit::Bytes, t, val, cap, len, true) { d.diag.info("01004") } else { SUCCESS };
    match id {
        ODBC_CURSORS => return number(d.cursors.get()),
        TRACE => return number(d.trace.get()),
        TRACE_FILE => return string(&d.trace_file.with(|t| t.clone())),
        _ => {}
    }
    let drv = match (d.drv.get(), d.link.get()) {
        (Some(drv), Link::On) => drv,
        _ => {
            let set = d.attrs.with(|l| l.iter().find(|a| a.id == id).map(|a| (a.val, a.text.clone())));
            return match (set, id) {
                (Some((_, Some(t))), _) => string(&t),
                (Some((v, None)), _) => number(v),
                // SQL_ATTR_AUTOCOMMIT's default, SQL_ATTR_ACCESS_MODE's,
                // SQL_ATTR_LOGIN_TIMEOUT's.
                (None, 102) => number(1),
                (None, 101 | 103) => number(0),
                _ => d.diag.post("08003"),
            };
        }
    };
    let f = if drv.v3 { driver::GET_CONNECT_ATTR } else { driver::GET_CONNECT_OPTION };
    if !drv.has(f) {
        return d.diag.post("IM001");
    }
    if !is_text(id, 0) {
        let r = if drv.v3 { drv.call(f, &[d.h.get(), id as usize, val, cap as usize, len]) } else { drv.call(f, &[d.h.get(), id as usize, val]) };
        if ok(r) && !drv.v3 {
            put(len, if long(id) { size_of::<usize>() as u32 } else { 4 });
        }
        return d.diag.from_driver(r);
    }
    if !drv.v3 {
        // SQL_MAX_OPTION_STRING_LENGTH
        let mut b = [0u16; 257];
        let r = d.diag.from_driver(drv.call(f, &[d.h.get(), id as usize, b.as_mut_ptr() as usize]));
        if !ok(r) {
            return r;
        }
        let t = if drv.enc(f) == Enc::W { from_w(b.as_ptr()) } else { from_a(b.as_ptr() as *const u8) };
        return if give(e, Unit::Bytes, &t.unwrap_or_default(), val, cap, len, true) { d.diag.info("01004") } else { r };
    }
    let mut o = Out::new(e, drv.enc(f), Unit::Bytes, val, cap, len, true);
    let a = o.args();
    let r = d.diag.from_driver(drv.call(f, &[d.h.get(), id as usize, a[0], a[1], a[2]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetConnectAttr(h: usize, id: i32, val: usize, cap: i32, len: usize) -> Ret {
    told("SQLGetConnectAttr", get_connect(Enc::A, h, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetConnectAttrW(h: usize, id: i32, val: usize, cap: i32, len: usize) -> Ret {
    told("SQLGetConnectAttrW", get_connect(Enc::W, h, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetConnectOption(h: usize, id: u16, val: usize) -> Ret {
    told("SQLGetConnectOption", get_connect(Enc::A, h, id as i32, val, if is_text(id as i32, 0) { 256 } else { 0 }, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetConnectOptionW(h: usize, id: u16, val: usize) -> Ret {
    told("SQLGetConnectOptionW", get_connect(Enc::W, h, id as i32, val, if is_text(id as i32, 0) { 512 } else { 0 }, 0))
}

// ---- What the driver is and has ----

/// SQLGetInfo's answers that are strings.
const TEXT_INFO: &[u16] = &[
    2, 6, 7, 10, 11, 13, 14, 16, 17, 18, 19, 20, 21, 25, 27, 29, 36, 37, 38, 39, 40, 41, 42, 45, 47, 73, 77, 87, 89, 90, 94, 103, 111, 113, 171, 10000, 10002, 10003, 10004,
];

fn get_info(e: Enc, h: usize, id: u16, val: usize, cap: i16, len: usize) -> Ret {
    let Some(d) = handles::dbc(h) else { return INVALID_HANDLE };
    d.diag.clear();
    if cap < 0 && TEXT_INFO.contains(&id) {
        return d.diag.post("HY090");
    }
    // SQL_ODBC_VER, SQL_DM_VER: the driver manager's, connected or not.
    if let Some(t) = match id {
        10 => Some("03.52.0000"),
        171 => Some("03.52.1830.0000"),
        _ => None,
    } {
        return if give(e, Unit::Bytes, &w(t), val, cap as i32, len, false) { d.diag.info("01004") } else { SUCCESS };
    }
    let (Some(drv), Link::On) = (d.drv.get(), d.link.get()) else { return d.diag.post("08003") };
    // The driver's own handles.
    let own = match id {
        3 => Some(d.h.get()),
        4 => Some(drv.env.get()),
        5 if val != 0 => match handles::stmt(peek(val)) {
            Some(s) => Some(s.h),
            None => return d.diag.post("HY024"),
        },
        76 => Some(drv.lib),
        135 if val != 0 => match handles::desc(peek(val)) {
            Some(x) => Some(x.h),
            None => return d.diag.post("HY024"),
        },
        _ => None,
    };
    if let Some(v) = own {
        put(val, v);
        put(len, size_of::<usize>() as u16);
        return SUCCESS;
    }
    if !drv.has(driver::GET_INFO) {
        return d.diag.post("IM001");
    }
    if !TEXT_INFO.contains(&id) {
        return d.diag.from_driver(drv.call(driver::GET_INFO, &[d.h.get(), id as usize, val, cap as i32 as usize, len]));
    }
    let mut o = Out::new(e, drv.enc(driver::GET_INFO), Unit::Bytes, val, cap as i32, len, false);
    let a = o.args();
    let r = d.diag.from_driver(drv.call(driver::GET_INFO, &[d.h.get(), id as usize, a[0], a[1], a[2]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetInfo(h: usize, id: u16, val: usize, cap: i16, len: usize) -> Ret {
    told("SQLGetInfo", get_info(Enc::A, h, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetInfoW(h: usize, id: u16, val: usize, cap: i16, len: usize) -> Ret {
    told("SQLGetInfoW", get_info(Enc::W, h, id, val, cap, len))
}

/// Whether the program can call function `f`: the driver manager's own,
/// the driver's, and those made of others the driver has.
fn supported(drv: &Driver, f: usize) -> bool {
    use driver::*;
    let any = |l: &[usize]| l.iter().any(|&x| drv.has(x));
    match f {
        ALLOC_CONNECT | ALLOC_ENV | ALLOC_STMT | ALLOC_HANDLE | ALLOC_HANDLE_STD | FREE_CONNECT | FREE_ENV | FREE_HANDLE | DATA_SOURCES | DRIVERS | GET_FUNCTIONS | ERROR_
        | GET_DIAG_REC | GET_DIAG_FIELD | GET_ENV_ATTR | SET_ENV_ATTR => true,
        COL_ATTRIBUTES | COL_ATTRIBUTE => any(&[COL_ATTRIBUTES, COL_ATTRIBUTE]),
        TRANSACT | END_TRAN => any(&[TRANSACT, END_TRAN]),
        BIND_PARAM | SET_PARAM | BIND_PARAMETER => any(&[BIND_PARAMETER, SET_PARAM]),
        CLOSE_CURSOR => any(&[CLOSE_CURSOR, FREE_STMT]),
        GET_CONNECT_ATTR | GET_CONNECT_OPTION => any(&[GET_CONNECT_ATTR, GET_CONNECT_OPTION]),
        SET_CONNECT_ATTR | SET_CONNECT_OPTION => any(&[SET_CONNECT_ATTR, SET_CONNECT_OPTION]),
        GET_STMT_ATTR | GET_STMT_OPTION => any(&[GET_STMT_ATTR, GET_STMT_OPTION]),
        SET_STMT_ATTR | SET_STMT_OPTION => any(&[SET_STMT_ATTR, SET_STMT_OPTION]),
        EXTENDED_FETCH | FETCH_SCROLL => any(&[EXTENDED_FETCH, FETCH_SCROLL]),
        PARAM_OPTIONS => any(&[PARAM_OPTIONS, SET_STMT_ATTR]),
        SET_SCROLL_OPTIONS => any(&[SET_SCROLL_OPTIONS, SET_STMT_ATTR, SET_STMT_OPTION]),
        BULK_OPERATIONS => any(&[BULK_OPERATIONS]),
        _ => drv.has(f),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetFunctions(h: usize, id: u16, out: usize) -> Ret {
    let (d, drv) = match connected(h) {
        Ok(v) => v,
        // ODBC's answer for an unconnected one: HY010.
        Err(ERROR) => {
            let Some(d) = handles::dbc(h) else { return INVALID_HANDLE };
            d.diag.clear();
            return d.diag.post("HY010");
        }
        Err(r) => return r,
    };
    let each = || (1..driver::COUNT).filter(|&f| supported(drv, f)).map(|f| FUNCS[f].1);
    match id {
        // SQL_API_ODBC3_ALL_FUNCTIONS: a bit each.
        999 => {
            let mut b = [0u16; 250];
            for i in each() {
                b[i as usize >> 4] |= 1 << (i & 15);
            }
            put(out, b);
        }
        // SQL_API_ALL_FUNCTIONS: ODBC 2's, a word each.
        0 => {
            let mut b = [0u16; 100];
            for i in each().filter(|&i| i < 100) {
                b[i as usize] = 1;
            }
            put(out, b);
        }
        _ if id > 100 && !(1001..2000).contains(&id) => return d.diag.post("HY095"),
        _ => put(out, each().any(|i| i == id) as u16),
    }
    told("SQLGetFunctions", SUCCESS)
}

fn native(e: Enc, h: usize, s: usize, n: i32, buf: usize, cap: i32, len: usize) -> Ret {
    let (d, drv) = match connected(h) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !drv.has(driver::NATIVE_SQL) {
        return d.diag.post("IM001");
    }
    let to = drv.enc(driver::NATIVE_SQL);
    let Ok(i) = In::new(e, to, s, n, Unit::Chars) else { return d.diag.post("HY090") };
    let mut o = Out::new(e, to, Unit::Chars, buf, cap, len, true);
    let a = o.args();
    let r = d.diag.from_driver(drv.call(driver::NATIVE_SQL, &[d.h.get(), i.p, i.len as usize, a[0], a[1], a[2]]));
    o.done(r, &d.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLNativeSql(h: usize, s: usize, n: i32, buf: usize, cap: i32, len: usize) -> Ret {
    told("SQLNativeSql", native(Enc::A, h, s, n, buf, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLNativeSqlW(h: usize, s: usize, n: i32, buf: usize, cap: i32, len: usize) -> Ret {
    told("SQLNativeSqlW", native(Enc::W, h, s, n, buf, cap, len))
}
