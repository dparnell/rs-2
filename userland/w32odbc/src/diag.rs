//! Diagnostics. A handle's records are the driver manager's own, then
//! the driver's, which the driver keeps until the next call: they are
//! asked for when the program asks. An ODBC 2 driver's SQLError gives
//! each record once, so its records are taken over here first.

use alloc::vec::Vec;

use crate::conv::{give, Enc, Out, Unit};
use crate::driver::{Driver, GET_DIAG_FIELD, GET_DIAG_REC};
use crate::util::*;
use crate::*;

#[derive(Clone)]
pub struct Rec {
    pub state: [u8; 5],
    pub native: i32,
    pub text: W,
}

struct Inner {
    recs: Vec<Rec>,
    /// The last call went to the driver, which may have records.
    driver: bool,
    /// The last call's result.
    ret: Ret,
    /// How many SQLError has given.
    told: usize,
}

pub struct Diag(Global<Inner>);

/// The driver manager's messages.
fn message(state: &str) -> &'static str {
    match state {
        "01004" => "String data, right truncated",
        "07009" => "Invalid descriptor index",
        "08001" => "Client unable to establish connection",
        "08002" => "Connection in use",
        "08003" => "Connection not open",
        "24000" => "Invalid cursor state",
        "HY000" => "General error",
        "HY003" => "Program type out of range",
        "HY009" => "Invalid use of null pointer",
        "HY010" => "Function sequence error",
        "HY011" => "Attribute cannot be set now",
        "HY012" => "Invalid transaction operation code",
        "HY017" => "Invalid use of an automatically allocated descriptor handle",
        "HY024" => "Invalid attribute value",
        "HY090" => "Invalid string or buffer length",
        "HY091" => "Invalid descriptor field identifier",
        "HY092" => "Invalid attribute/option identifier",
        "HY095" => "Function type out of range",
        "HY096" => "Information type out of range",
        "HY105" => "Invalid parameter type",
        "HY107" => "Row value out of range",
        "HY103" => "Invalid retrieval code",
        "HY110" => "Invalid driver completion",
        "HYC00" => "Optional feature not implemented",
        "IM001" => "Driver does not support this function",
        "IM002" => "Data source name not found and no default driver specified",
        "IM003" => "Specified driver could not be loaded",
        "IM004" => "Driver's SQLAllocHandle on SQL_HANDLE_ENV failed",
        "IM005" => "Driver's SQLAllocHandle on SQL_HANDLE_DBC failed",
        "IM006" => "Driver's SQLSetConnectAttr failed",
        "IM007" => "No data source or driver specified; dialog prohibited",
        "IM008" => "Dialog failed",
        "IM010" => "Data source name too long",
        "IM012" => "DRIVER keyword syntax error",
        "IM014" => "Invalid name of File DSN",
        _ => "Error",
    }
}

impl Diag {
    pub const fn new() -> Diag {
        Diag(Global::new(Inner { recs: Vec::new(), driver: false, ret: SUCCESS, told: 0 }))
    }

    /// The start of a call.
    pub fn clear(&self) {
        self.0.with(|i| {
            i.recs.clear();
            i.driver = false;
            i.ret = SUCCESS;
            i.told = 0;
        });
    }

    pub fn push(&self, r: Rec) {
        if tracing() {
            log(format_args!("odbc32: {} {} {}", core::str::from_utf8(&r.state).unwrap_or(""), r.native, show(&r.text)));
        }
        self.0.with(|i| i.recs.push(r));
    }

    fn own(&self, state: &str, more: &str) {
        let text = w(&alloc::format!("[rs2][ODBC Driver Manager] {}{more}", message(state)));
        self.push(Rec { state: state.as_bytes().try_into().unwrap_or(*b"HY000"), native: 0, text });
    }

    /// An error of the driver manager's: SQL_ERROR.
    pub fn post(&self, state: &str) -> Ret {
        self.post_more(state, "")
    }

    pub fn post_more(&self, state: &str, more: &str) -> Ret {
        self.own(state, more);
        self.0.with(|i| i.ret = ERROR);
        ERROR
    }

    /// A warning: SQL_SUCCESS_WITH_INFO.
    pub fn info(&self, state: &str) -> Ret {
        self.own(state, "");
        self.0.with(|i| i.ret = INFO);
        INFO
    }

    /// The driver answered `r`.
    pub fn from_driver(&self, r: Ret) -> Ret {
        self.0.with(|i| {
            i.driver = true;
            i.ret = r;
        });
        r
    }

    pub fn set_ret(&self, r: Ret) {
        self.0.with(|i| i.ret = r);
    }
}

/// Where a handle's records are.
pub struct Src {
    pub diag: &'static Diag,
    pub drv: Option<&'static Driver>,
    pub kind: usize,
    /// The driver's handle.
    pub h: usize,
    /// The program's ODBC version.
    pub ver: usize,
}

/// Record `n` (from 1) of the driver's handle `h`, through SQLGetDiagRec.
fn record3(drv: &Driver, kind: usize, h: usize, n: i16) -> Option<Rec> {
    let wide = drv.enc(GET_DIAG_REC) == Enc::W;
    let mut cap = 1024usize;
    loop {
        let (mut st, mut native, mut len) = ([0u16; 8], 0i32, 0i16);
        let mut buf = alloc::vec![0u16; cap + 1];
        let a = [kind, h, n as usize, st.as_mut_ptr() as usize, &mut native as *mut i32 as usize, buf.as_mut_ptr() as usize, cap as usize, &mut len as *mut i16 as usize];
        let r = drv.call(GET_DIAG_REC, &a);
        if !ok(r) {
            return None;
        }
        if r == INFO && len as usize >= cap && cap < 0x7000 {
            cap = 0x7FF0;
            continue;
        }
        return Some(Rec { state: state_of(&st, wide), native, text: if wide { from_w(buf.as_ptr()) } else { from_a(buf.as_ptr() as *const u8) }.unwrap_or_default() });
    }
}

fn state_of(st: &[u16; 8], wide: bool) -> [u8; 5] {
    let mut s = [b'0'; 5];
    for (i, c) in s.iter_mut().enumerate() {
        *c = if wide { st[i] as u8 } else { (st[i / 2] >> (8 * (i % 2))) as u8 };
    }
    s
}

/// The next record of an ODBC 2 driver's SQLError.
fn record2(drv: &Driver, kind: usize, h: usize) -> Option<Rec> {
    let wide = drv.enc(crate::driver::ERROR_) == Enc::W;
    let (mut st, mut native, mut len) = ([0u16; 8], 0i32, 0i16);
    let mut buf = [0u16; 513];
    let on = |k| if k == kind { h } else { 0 };
    let a = [on(H_ENV), on(H_DBC), on(H_STMT), st.as_mut_ptr() as usize, &mut native as *mut i32 as usize, buf.as_mut_ptr() as usize, 512, &mut len as *mut i16 as usize];
    if !ok(drv.call(crate::driver::ERROR_, &a)) {
        return None;
    }
    Some(Rec { state: state_of(&st, wide), native, text: if wide { from_w(buf.as_ptr()) } else { from_a(buf.as_ptr() as *const u8) }.unwrap_or_default() })
}

/// All the records the driver has for its handle.
pub fn driver_records(drv: &Driver, kind: usize, h: usize) -> Vec<Rec> {
    let mut out = Vec::new();
    while out.len() < 64 {
        let r = if drv.v3 { record3(drv, kind, h, out.len() as i16 + 1) } else { record2(drv, kind, h) };
        match r {
            Some(r) => out.push(r),
            None => break,
        }
    }
    out
}

/// An ODBC 2 SQLSTATE as ODBC 3 has it.
fn to3(s: [u8; 5]) -> [u8; 5] {
    let t = match &s {
        b"01S03" | b"01S04" => b"01001",
        b"22003" => b"22003",
        b"22005" => b"22018",
        b"22008" => b"22008",
        b"24000" => b"24000",
        b"37000" => b"42000",
        b"70100" => b"HY018",
        b"S0001" => b"42S01",
        b"S0002" => b"42S02",
        b"S0011" => b"42S11",
        b"S0012" => b"42S12",
        b"S0021" => b"42S21",
        b"S0022" => b"42S22",
        b"S0023" => b"42S23",
        b"S1002" | b"S1093" => b"07009",
        b"S1010" => b"HY010",
        _ if s.starts_with(b"S1") => return [b'H', b'Y', s[2], s[3], s[4]],
        _ => return s,
    };
    *t
}

/// An ODBC 3 SQLSTATE for an ODBC 2 program.
fn to2(s: [u8; 5]) -> [u8; 5] {
    let t = match &s {
        b"07009" => b"S1002",
        b"HY024" => b"S1009",
        b"HY018" => b"70100",
        b"42000" => b"37000",
        b"42S01" => b"S0001",
        b"42S02" => b"S0002",
        b"42S11" => b"S0011",
        b"42S12" => b"S0012",
        b"42S21" => b"S0021",
        b"42S22" => b"S0022",
        _ if s.starts_with(b"HY") => return [b'S', b'1', s[2], s[3], s[4]],
        _ => return s,
    };
    *t
}

impl Src {
    /// The records of an ODBC 2 driver become the driver manager's.
    fn take_over(&self) {
        let Some(drv) = self.drv.filter(|d| !d.v3 && self.h != 0) else { return };
        if self.diag.0.with(|i| core::mem::replace(&mut i.driver, false)) {
            for r in driver_records(drv, self.kind, self.h) {
                self.diag.0.with(|i| i.recs.push(r));
            }
        }
    }

    /// The driver, when it has records: (it, how many are here before).
    fn in_driver(&self) -> (Option<&'static Driver>, usize) {
        let (n, d) = self.diag.0.with(|i| (i.recs.len(), i.driver));
        (self.drv.filter(|x| d && x.v3 && self.h != 0), n)
    }

    /// Record `n`, from 1.
    pub fn record(&self, n: usize) -> Option<Rec> {
        self.take_over();
        let here = self.diag.0.with(|i| i.recs.get(n.wrapping_sub(1)).cloned());
        // An ODBC 3 driver knows the program's version and answers so.
        let mut r = match here {
            Some(r) => r,
            None => {
                let (d, before) = self.in_driver();
                let r = record3(d?, self.kind, self.h, (n - before) as i16)?;
                return Some(r);
            }
        };
        r.state = if self.ver == 2 { to2(r.state) } else { to3(r.state) };
        Some(r)
    }

    fn count(&self) -> i32 {
        self.take_over();
        let (d, n) = self.in_driver();
        let Some(d) = d else { return n as i32 };
        let mut more = 0i32;
        if d.has(GET_DIAG_FIELD) {
            // SQL_DIAG_NUMBER
            d.call(GET_DIAG_FIELD, &[self.kind, self.h, 0, 2, &mut more as *mut i32 as usize, (-6i32) as usize, 0]);
        } else {
            more = driver_records(d, self.kind, self.h).len() as i32;
        }
        n as i32 + more
    }
}

fn give_state(e: Enc, s: [u8; 5], p: usize) {
    if p != 0 {
        give(e, Unit::Chars, &a2w(&s), p, 6, 0, false);
    }
}

fn get_rec(e: Enc, kind: usize, h: usize, n: i16, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    let Some(s) = handles::diag_of(kind, h) else { return INVALID_HANDLE };
    if n < 1 || cap < 0 {
        return ERROR;
    }
    let Some(r) = s.record(n as usize) else { return NO_DATA };
    give_state(e, r.state, state);
    put(native, r.native);
    give(e, Unit::Chars, &r.text, buf, cap as i32, len, false) as Ret
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDiagRec(kind: i16, h: usize, n: i16, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    get_rec(Enc::A, kind as usize, h, n, state, native, buf, cap, len)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDiagRecW(kind: i16, h: usize, n: i16, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    get_rec(Enc::W, kind as usize, h, n, state, native, buf, cap, len)
}

/// ODBC 2's: each record once, of the innermost handle given.
fn error(e: Enc, henv: usize, hdbc: usize, hstmt: usize, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    let (kind, h) = if hstmt != 0 {
        (H_STMT, hstmt)
    } else if hdbc != 0 {
        (H_DBC, hdbc)
    } else {
        (H_ENV, henv)
    };
    let Some(s) = handles::diag_of(kind, h) else { return INVALID_HANDLE };
    if cap < 0 {
        return ERROR;
    }
    let n = s.diag.0.with(|i| i.told + 1);
    let Some(r) = s.record(n) else {
        give_state(e, *b"00000", state);
        put(len, 0i16);
        return NO_DATA;
    };
    s.diag.0.with(|i| i.told = n);
    give_state(e, r.state, state);
    put(native, r.native);
    give(e, Unit::Chars, &r.text, buf, cap as i32, len, false) as Ret
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLError(henv: usize, hdbc: usize, hstmt: usize, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    error(Enc::A, henv, hdbc, hstmt, state, native, buf, cap, len)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLErrorW(henv: usize, hdbc: usize, hstmt: usize, state: usize, native: usize, buf: usize, cap: i16, len: usize) -> Ret {
    error(Enc::W, henv, hdbc, hstmt, state, native, buf, cap, len)
}

/// The fields that are strings: SQLSTATE, the message, the dynamic
/// function, the origins, the connection and server names.
fn is_text(id: i16) -> bool {
    matches!(id, 4 | 6..=11)
}

fn get_field(e: Enc, kind: usize, h: usize, n: i16, id: i16, buf: usize, cap: i16, len: usize) -> Ret {
    let Some(s) = handles::diag_of(kind, h) else { return INVALID_HANDLE };
    if n < 0 {
        return ERROR;
    }
    let text = |t: &str| give(e, Unit::Bytes, &w(t), buf, cap as i32, len, false) as Ret;
    let header = matches!(id, 1 | 2 | 3 | 7 | 12 | -1249);
    match id {
        1 => {
            put(buf, s.diag.0.with(|i| i.ret) as i16);
            return SUCCESS;
        }
        2 => {
            put(buf, s.count());
            return SUCCESS;
        }
        _ => {}
    }
    s.take_over();
    let (d, before) = s.in_driver();
    // Of the driver's records, or of the header: the driver's answer.
    let n = if header { 0 } else { n as usize };
    if header || n > before {
        let Some(d) = d.filter(|d| d.has(GET_DIAG_FIELD)) else {
            if !header {
                return NO_DATA;
            }
            return if id == 7 { text("") } else { if matches!(id, 3 | -1249) { put(buf, 0isize) } else { put(buf, 0i32) }; SUCCESS };
        };
        let n = if header { 0 } else { (n - before) as usize };
        if !is_text(id) {
            return d.call(GET_DIAG_FIELD, &[s.kind, s.h, n, id as usize, buf, cap as usize, len]);
        }
        let mut o = Out::new(e, d.enc(GET_DIAG_FIELD), Unit::Bytes, buf, cap as i32, len, false);
        let a = o.args();
        let r = d.call(GET_DIAG_FIELD, &[s.kind, s.h, n, id as usize, a[0], a[1], a[2]]);
        // (A cut text is not a record of its own here.)
        static NONE: Diag = Diag::new();
        let r = o.done(r, &NONE);
        NONE.clear();
        return r;
    }
    if n == 0 {
        return ERROR;
    }
    let Some(r) = s.record(n) else { return NO_DATA };
    let st = core::str::from_utf8(&r.state).unwrap_or("HY000");
    match id {
        4 => text(st),
        5 => {
            put(buf, r.native);
            SUCCESS
        }
        6 => give(e, Unit::Bytes, &r.text, buf, cap as i32, len, false) as Ret,
        8 => text(if st.starts_with("IM") { "ODBC 3.0" } else { "ISO 9075" }),
        9 => text(if st.starts_with("IM") || st.as_bytes()[2] == b'S' { "ODBC 3.0" } else { "ISO 9075" }),
        10 | 11 => text(""),
        // SQL_DIAG_COLUMN_NUMBER, SQL_DIAG_ROW_NUMBER: none.
        -1247 => {
            put(buf, -1i32);
            SUCCESS
        }
        -1248 => {
            put(buf, -1isize);
            SUCCESS
        }
        _ => ERROR,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDiagField(kind: i16, h: usize, n: i16, id: i16, buf: usize, cap: i16, len: usize) -> Ret {
    get_field(Enc::A, kind as usize, h, n, id, buf, cap, len)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetDiagFieldW(kind: i16, h: usize, n: i16, id: i16, buf: usize, cap: i16, len: usize) -> Ret {
    get_field(Enc::W, kind as usize, h, n, id, buf, cap, len)
}
