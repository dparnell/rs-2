//! Statements: preparing, executing, the catalog functions, columns and
//! parameters, fetching, the statement's attributes; and what ODBC 2 and
//! 3 call each other's functions and types.

use alloc::vec::Vec;

use crate::conv::{text, Enc, In, Out, Unit};
use crate::driver::{self, told, FUNCS};
use crate::handles::{self, Cur, Run, Stmt};
use crate::*;

/// The start of function `f` of a statement: its diagnostics go, and the
/// calls it cannot take now are HY010.
fn enter(h: u32, f: usize) -> Result<&'static Stmt, Ret> {
    let s = handles::stmt(h).ok_or(INVALID_HANDLE)?;
    s.diag.clear();
    let busy = s.busy.get();
    let data = matches!(f, driver::PARAM_DATA | driver::PUT_DATA);
    if (busy != 0 && busy != f) || (s.need.get() != 0) != data {
        // (A call still executing is made again until it is done.)
        if busy != f {
            return Err(s.diag.post("HY010"));
        }
    }
    Ok(s)
}

/// Call the driver's function `f`: IM001 if it has none.
fn call(s: &Stmt, f: usize, args: &[u32]) -> Ret {
    if !s.drv.has(f) {
        return s.diag.post("IM001");
    }
    let r = s.drv.call(f, args);
    s.busy.set(if r == STILL_EXECUTING { f } else { 0 });
    if r != STILL_EXECUTING {
        s.keep.with(|k| k.clear());
    }
    s.diag.from_driver(r)
}

fn name(f: usize, e: Enc) -> alloc::string::String {
    alloc::format!("SQL{}{}", FUNCS[f].0, if e == Enc::W { "W" } else { "" })
}

/// After a call that executes: the statement may have a cursor now.
fn executed(s: &Stmt, f: usize, r: Ret) -> Ret {
    match r {
        NEED_DATA => s.need.set(f),
        SUCCESS | INFO | NO_DATA => {
            s.need.set(0);
            s.run.set(Run::Done);
            s.cur.set(Cur::Maybe);
        }
        STILL_EXECUTING => {}
        _ => s.need.set(0),
    }
    r
}

/// The result set is gone: back to prepared, or nothing.
fn closed(s: &Stmt) {
    s.cur.set(Cur::No);
    s.run.set(if s.prepared.get() { Run::Prepared } else { Run::No });
}

/// The string arguments of a call for the driver, kept while it is
/// executing. `strs`: pointers and lengths.
fn strings(s: &Stmt, e: Enc, f: usize, strs: &[(u32, i32)]) -> Result<Vec<u32>, Ret> {
    let to = s.drv.enc(f);
    let mut keep = Vec::new();
    let mut a = Vec::new();
    for &(p, n) in strs {
        let i = In::new(e, to, p, n, Unit::Chars).map_err(|_| s.diag.post("HY090"))?;
        a.extend_from_slice(&[i.p, i.len as u32]);
        keep.push(i);
    }
    if e != to {
        // (The text of a call repeated while it executes is the same: the
        // driver has had the first.)
        s.keep.with(|k| k.append(&mut keep));
    }
    Ok(a)
}

// ---- Types: ODBC 3 gave dates and times other numbers ----

/// A date or time type (C or SQL) as ODBC 2 (9, 10, 11) or 3 (91, 92,
/// 93) has it.
fn dated(t: i16, v3: bool) -> i16 {
    match t {
        9..=11 if v3 => t + 82,
        91..=93 if !v3 => t - 82,
        _ => t,
    }
}

/// The driver's answer in the program's version.
fn type_out(s: &Stmt, p: u32) {
    if p != 0 {
        let t: i16 = peek(p);
        put(p, dated(t, s.dbc.env.ver.get() != 2));
    }
}

// ---- Executing ----

fn exec_text(e: Enc, f: usize, h: u32, p: u32, n: i32) -> Ret {
    let s = match enter(h, f) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if p == 0 {
        return s.diag.post("HY009");
    }
    if s.cur.get() == Cur::Open && s.busy.get() == 0 {
        return s.diag.post("24000");
    }
    let mut a = alloc::vec![s.h];
    match strings(s, e, f, &[(p, n)]) {
        Ok(v) => a.extend(v),
        Err(r) => return r,
    }
    let r = call(s, f, &a);
    if f == driver::PREPARE {
        if ok(r) {
            s.prepared.set(true);
            s.run.set(Run::Prepared);
            s.cur.set(Cur::No);
        }
        return r;
    }
    if r != STILL_EXECUTING {
        s.prepared.set(false);
    }
    executed(s, f, r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLPrepare(h: u32, p: u32, n: i32) -> Ret {
    told("SQLPrepare", exec_text(Enc::A, driver::PREPARE, h, p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLPrepareW(h: u32, p: u32, n: i32) -> Ret {
    told("SQLPrepareW", exec_text(Enc::W, driver::PREPARE, h, p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLExecDirect(h: u32, p: u32, n: i32) -> Ret {
    told("SQLExecDirect", exec_text(Enc::A, driver::EXEC_DIRECT, h, p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLExecDirectW(h: u32, p: u32, n: i32) -> Ret {
    told("SQLExecDirectW", exec_text(Enc::W, driver::EXEC_DIRECT, h, p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLExecute(h: u32) -> Ret {
    let s = match enter(h, driver::EXECUTE) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if !s.prepared.get() {
        return s.diag.post("HY010");
    }
    if s.cur.get() == Cur::Open {
        return s.diag.post("24000");
    }
    let r = call(s, driver::EXECUTE, &[s.h]);
    told("SQLExecute", executed(s, driver::EXECUTE, r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLParamData(h: u32, val: u32) -> Ret {
    let s = match enter(h, driver::PARAM_DATA) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let f = s.need.get();
    let r = call(s, driver::PARAM_DATA, &[s.h, val]);
    told(
        "SQLParamData",
        match f {
            driver::EXECUTE | driver::EXEC_DIRECT => executed(s, f, r),
            // SQLSetPos's and SQLBulkOperations': the cursor stays.
            _ => {
                if r != NEED_DATA && r != STILL_EXECUTING {
                    s.need.set(0);
                }
                r
            }
        },
    )
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLPutData(h: u32, data: u32, n: i32) -> Ret {
    match enter(h, driver::PUT_DATA) {
        Ok(s) => told("SQLPutData", call(s, driver::PUT_DATA, &[s.h, data, n as u32])),
        Err(r) => r,
    }
}

/// From any thread, whatever the statement is doing.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLCancel(h: u32) -> Ret {
    let Some(s) = handles::stmt(h) else { return INVALID_HANDLE };
    if s.busy.get() == 0 {
        s.diag.clear();
    }
    if !s.drv.has(driver::CANCEL) {
        return s.diag.post("IM001");
    }
    let r = s.drv.call(driver::CANCEL, &[s.h]);
    if ok(r) {
        s.need.set(0);
    }
    told("SQLCancel", s.diag.from_driver(r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLCancelHandle(kind: i16, h: u32) -> Ret {
    if kind as u32 == H_STMT {
        return SQLCancel(h);
    }
    let Some(s) = handles::diag_of(kind as u32, h) else { return INVALID_HANDLE };
    s.diag.clear();
    s.diag.post("IM001")
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFreeStmt(h: u32, what: u16) -> Ret {
    // SQL_DROP
    if what == 1 {
        return told("SQLFreeStmt", handles::free(H_STMT, h));
    }
    let s = match enter(h, driver::FREE_STMT) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if what > 3 {
        return s.diag.post("HY092");
    }
    let r = call(s, driver::FREE_STMT, &[s.h, what as u32]);
    if ok(r) && what == 0 {
        closed(s);
    }
    told("SQLFreeStmt", r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLCloseCursor(h: u32) -> Ret {
    let s = match enter(h, driver::CLOSE_CURSOR) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.cur.get() == Cur::No {
        return s.diag.post("24000");
    }
    let r = if s.drv.has(driver::CLOSE_CURSOR) { call(s, driver::CLOSE_CURSOR, &[s.h]) } else { call(s, driver::FREE_STMT, &[s.h, 0]) };
    if ok(r) {
        closed(s);
    }
    told("SQLCloseCursor", r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLMoreResults(h: u32) -> Ret {
    let s = match enter(h, driver::MORE_RESULTS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() != Run::Done {
        return NO_DATA;
    }
    // A driver without it has one result only.
    let r = if s.drv.has(driver::MORE_RESULTS) { call(s, driver::MORE_RESULTS, &[s.h]) } else { NO_DATA };
    match r {
        NO_DATA => closed(s),
        SUCCESS | INFO => s.cur.set(Cur::Maybe),
        _ => {}
    }
    told("SQLMoreResults", r)
}

// ---- The catalog ----

/// `head`, the strings, `tail`.
fn catalog(e: Enc, f: usize, h: u32, head: &[u32], strs: &[(u32, i16)], tail: &[u32]) -> Ret {
    let s = match enter(h, f) {
        Ok(s) => s,
        Err(r) => return told(&name(f, e), r),
    };
    if s.cur.get() == Cur::Open && s.busy.get() == 0 {
        return s.diag.post("24000");
    }
    let l: Vec<(u32, i32)> = strs.iter().map(|&(p, n)| (p, n as i32)).collect();
    let mut a = alloc::vec![s.h];
    a.extend_from_slice(head);
    match strings(s, e, f, &l) {
        Ok(v) => a.extend(v),
        Err(r) => return r,
    }
    a.extend_from_slice(tail);
    let r = call(s, f, &a);
    if ok(r) {
        s.prepared.set(false);
    }
    told(&name(f, e), executed(s, f, r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLTables(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::A, driver::TABLES, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLTablesW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::W, driver::TABLES, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColumns(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::A, driver::COLUMNS, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColumnsW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::W, driver::COLUMNS, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColumnPrivileges(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::A, driver::COLUMN_PRIVILEGES, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColumnPrivilegesW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::W, driver::COLUMN_PRIVILEGES, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLProcedureColumns(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::A, driver::PROCEDURE_COLUMNS, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLProcedureColumnsW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, y: u32, yn: i16) -> Ret {
    catalog(Enc::W, driver::PROCEDURE_COLUMNS, h, &[], &[(c, cn), (s, sn), (t, tn), (y, yn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLTablePrivileges(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::A, driver::TABLE_PRIVILEGES, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLTablePrivilegesW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::W, driver::TABLE_PRIVILEGES, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLPrimaryKeys(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::A, driver::PRIMARY_KEYS, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLPrimaryKeysW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::W, driver::PRIMARY_KEYS, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLProcedures(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::A, driver::PROCEDURES, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLProceduresW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16) -> Ret {
    catalog(Enc::W, driver::PROCEDURES, h, &[], &[(c, cn), (s, sn), (t, tn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLStatistics(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, uniq: u16, acc: u16) -> Ret {
    catalog(Enc::A, driver::STATISTICS, h, &[], &[(c, cn), (s, sn), (t, tn)], &[uniq as u32, acc as u32])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLStatisticsW(h: u32, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, uniq: u16, acc: u16) -> Ret {
    catalog(Enc::W, driver::STATISTICS, h, &[], &[(c, cn), (s, sn), (t, tn)], &[uniq as u32, acc as u32])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSpecialColumns(h: u32, id: u16, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, scope: u16, nul: u16) -> Ret {
    catalog(Enc::A, driver::SPECIAL_COLUMNS, h, &[id as u32], &[(c, cn), (s, sn), (t, tn)], &[scope as u32, nul as u32])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSpecialColumnsW(h: u32, id: u16, c: u32, cn: i16, s: u32, sn: i16, t: u32, tn: i16, scope: u16, nul: u16) -> Ret {
    catalog(Enc::W, driver::SPECIAL_COLUMNS, h, &[id as u32], &[(c, cn), (s, sn), (t, tn)], &[scope as u32, nul as u32])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLForeignKeys(h: u32, pc: u32, pcn: i16, ps: u32, psn: i16, pt: u32, ptn: i16, fc: u32, fcn: i16, fs: u32, fsn: i16, ft: u32, ftn: i16) -> Ret {
    catalog(Enc::A, driver::FOREIGN_KEYS, h, &[], &[(pc, pcn), (ps, psn), (pt, ptn), (fc, fcn), (fs, fsn), (ft, ftn)], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLForeignKeysW(h: u32, pc: u32, pcn: i16, ps: u32, psn: i16, pt: u32, ptn: i16, fc: u32, fcn: i16, fs: u32, fsn: i16, ft: u32, ftn: i16) -> Ret {
    catalog(Enc::W, driver::FOREIGN_KEYS, h, &[], &[(pc, pcn), (ps, psn), (pt, ptn), (fc, fcn), (fs, fsn), (ft, ftn)], &[])
}

fn type_info(e: Enc, h: u32, t: i16) -> Ret {
    let v3 = handles::stmt(h).is_some_and(|s| s.drv.v3 && s.dbc.env.ver.get() != 2);
    catalog(e, driver::GET_TYPE_INFO, h, &[dated(t, v3) as i32 as u32], &[], &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetTypeInfo(h: u32, t: i16) -> Ret {
    type_info(Enc::A, h, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetTypeInfoW(h: u32, t: i16) -> Ret {
    type_info(Enc::W, h, t)
}

// ---- The result's columns, and parameters ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLNumResultCols(h: u32, n: u32) -> Ret {
    let s = match enter(h, driver::NUM_RESULT_COLS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() == Run::No {
        return s.diag.post("HY010");
    }
    let mut c = 0i16;
    let r = call(s, driver::NUM_RESULT_COLS, &[s.h, &mut c as *mut i16 as u32]);
    if ok(r) {
        put(n, c);
        if s.run.get() == Run::Done {
            s.cur.set(if c > 0 { Cur::Open } else { Cur::No });
        }
    }
    told("SQLNumResultCols", r)
}

fn describe(e: Enc, h: u32, col: u16, buf: u32, cap: i16, len: u32, ty: u32, size: u32, dec: u32, null: u32) -> Ret {
    let f = driver::DESCRIBE_COL;
    let s = match enter(h, f) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() == Run::No {
        return s.diag.post("HY010");
    }
    if cap < 0 {
        return s.diag.post("HY090");
    }
    let mut o = Out::new(e, s.drv.enc(f), Unit::Chars, buf, cap as i32, len, false);
    let a = o.args();
    let r = call(s, f, &[s.h, col as u32, a[0], a[1], a[2], ty, size, dec, null]);
    if ok(r) {
        type_out(s, ty);
    }
    o.done(r, &s.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDescribeCol(h: u32, col: u16, buf: u32, cap: i16, len: u32, ty: u32, size: u32, dec: u32, null: u32) -> Ret {
    told("SQLDescribeCol", describe(Enc::A, h, col, buf, cap, len, ty, size, dec, null))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDescribeColW(h: u32, col: u16, buf: u32, cap: i16, len: u32, ty: u32, size: u32, dec: u32, null: u32) -> Ret {
    told("SQLDescribeColW", describe(Enc::W, h, col, buf, cap, len, ty, size, dec, null))
}

/// A column's attributes that are strings (a descriptor's too).
pub fn text_field(id: u16) -> bool {
    matches!(id, 1 | 14..=18 | 22 | 23 | 27..=29 | 1011)
}

fn col_attr(e: Enc, h: u32, col: u16, id: u16, buf: u32, cap: i16, len: u32, num: u32) -> Ret {
    // The call's name may be either version's; a repeated one must be the
    // same to the checks.
    let s = match enter(h, driver::COL_ATTRIBUTE).or_else(|r| if handles::stmt(h).is_some_and(|s| s.busy.get() == driver::COL_ATTRIBUTES) { enter(h, driver::COL_ATTRIBUTES) } else { Err(r) }) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() == Run::No {
        return s.diag.post("HY010");
    }
    let f = if s.drv.has(driver::COL_ATTRIBUTE) { driver::COL_ATTRIBUTE } else { driver::COL_ATTRIBUTES };
    // The count, the name and the nullability have a number in each
    // version; ODBC 3's lengths and precision are ODBC 2's nearest.
    let d = match (f, id) {
        (driver::COL_ATTRIBUTE, 0) => 1001,
        (driver::COL_ATTRIBUTE, 1) => 1011,
        (driver::COL_ATTRIBUTE, 7) => 1008,
        (driver::COL_ATTRIBUTES, 1001) => 0,
        (driver::COL_ATTRIBUTES, 1011) => 1,
        (driver::COL_ATTRIBUTES, 1008) => 7,
        (driver::COL_ATTRIBUTES, 1002) => 2,
        (driver::COL_ATTRIBUTES, 1003 | 1013) => 3,
        (driver::COL_ATTRIBUTES, 1005) => 4,
        (driver::COL_ATTRIBUTES, 1006) => 5,
        _ => id,
    };
    if !text_field(id) {
        let r = call(s, f, &[s.h, col as u32, d as u32, buf, cap as i32 as u32, len, num]);
        if ok(r) && id == 2 && num != 0 {
            let t: i32 = peek(num);
            put(num, dated(t as i16, s.dbc.env.ver.get() != 2) as i32);
        }
        return r;
    }
    if cap < 0 {
        return s.diag.post("HY090");
    }
    let mut o = Out::new(e, s.drv.enc(f), Unit::Bytes, buf, cap as i32, len, false);
    let a = o.args();
    let r = call(s, f, &[s.h, col as u32, d as u32, a[0], a[1], a[2], num]);
    o.done(r, &s.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColAttribute(h: u32, col: u16, id: u16, buf: u32, cap: i16, len: u32, num: u32) -> Ret {
    told("SQLColAttribute", col_attr(Enc::A, h, col, id, buf, cap, len, num))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColAttributeW(h: u32, col: u16, id: u16, buf: u32, cap: i16, len: u32, num: u32) -> Ret {
    told("SQLColAttributeW", col_attr(Enc::W, h, col, id, buf, cap, len, num))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColAttributes(h: u32, col: u16, id: u16, buf: u32, cap: i16, len: u32, num: u32) -> Ret {
    told("SQLColAttributes", col_attr(Enc::A, h, col, id, buf, cap, len, num))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLColAttributesW(h: u32, col: u16, id: u16, buf: u32, cap: i16, len: u32, num: u32) -> Ret {
    told("SQLColAttributesW", col_attr(Enc::W, h, col, id, buf, cap, len, num))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBindCol(h: u32, col: u16, ty: i16, buf: u32, cap: i32, ind: u32) -> Ret {
    let s = match enter(h, driver::BIND_COL) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if cap < 0 {
        return s.diag.post("HY090");
    }
    told("SQLBindCol", call(s, driver::BIND_COL, &[s.h, col as u32, dated(ty, s.drv.v3) as i32 as u32, buf, cap as u32, ind]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetData(h: u32, col: u16, ty: i16, buf: u32, cap: i32, ind: u32) -> Ret {
    let s = match enter(h, driver::GET_DATA) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() != Run::Done {
        return s.diag.post("HY010");
    }
    if s.cur.get() == Cur::No {
        return s.diag.post("24000");
    }
    if cap < 0 {
        return s.diag.post("HY090");
    }
    told("SQLGetData", call(s, driver::GET_DATA, &[s.h, col as u32, dated(ty, s.drv.v3) as i32 as u32, buf, cap as u32, ind]))
}

fn bind(h: u32, n: u16, io: i16, c: i16, ty: i16, size: u32, dec: i16, buf: u32, cap: i32, ind: u32) -> Ret {
    let s = match enter(h, driver::BIND_PARAMETER) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if n == 0 {
        return s.diag.post("07009");
    }
    if cap < 0 && cap != -1 {
        return s.diag.post("HY090");
    }
    if !(matches!(io, 1 | 2 | 4) || io == 8 || io == 16) {
        return s.diag.post("HY105");
    }
    let v = s.drv.v3;
    let (c, ty, dec) = (dated(c, v) as i32 as u32, dated(ty, v) as i32 as u32, dec as i32 as u32);
    if s.drv.has(driver::BIND_PARAMETER) {
        call(s, driver::BIND_PARAMETER, &[s.h, n as u32, io as u32, c, ty, size, dec, buf, cap as u32, ind])
    } else {
        call(s, driver::SET_PARAM, &[s.h, n as u32, c, ty, size, dec, buf, ind])
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBindParameter(h: u32, n: u16, io: i16, c: i16, ty: i16, size: u32, dec: i16, buf: u32, cap: i32, ind: u32) -> Ret {
    told("SQLBindParameter", bind(h, n, io, c, ty, size, dec, buf, cap, ind))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBindParam(h: u32, n: u16, c: i16, ty: i16, size: u32, dec: i16, buf: u32, ind: u32) -> Ret {
    told("SQLBindParam", bind(h, n, 1, c, ty, size, dec, buf, 0, ind))
}

/// ODBC 1's: SQL_PARAM_INPUT_OUTPUT, SQL_SETPARAM_VALUE_MAX.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetParam(h: u32, n: u16, c: i16, ty: i16, size: u32, dec: i16, buf: u32, ind: u32) -> Ret {
    told("SQLSetParam", bind(h, n, 2, c, ty, size, dec, buf, -1, ind))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLNumParams(h: u32, n: u32) -> Ret {
    let s = match enter(h, driver::NUM_PARAMS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() == Run::No {
        return s.diag.post("HY010");
    }
    told("SQLNumParams", call(s, driver::NUM_PARAMS, &[s.h, n]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLDescribeParam(h: u32, n: u16, ty: u32, size: u32, dec: u32, null: u32) -> Ret {
    let s = match enter(h, driver::DESCRIBE_PARAM) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if n == 0 {
        return s.diag.post("07009");
    }
    if s.run.get() == Run::No {
        return s.diag.post("HY010");
    }
    let r = call(s, driver::DESCRIBE_PARAM, &[s.h, n as u32, ty, size, dec, null]);
    if ok(r) {
        type_out(s, ty);
    }
    told("SQLDescribeParam", r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLRowCount(h: u32, n: u32) -> Ret {
    let s = match enter(h, driver::ROW_COUNT) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() != Run::Done {
        return s.diag.post("HY010");
    }
    told("SQLRowCount", call(s, driver::ROW_COUNT, &[s.h, n]))
}

// ---- Fetching ----

fn may_fetch(h: u32, f: usize) -> Result<&'static Stmt, Ret> {
    let s = enter(h, f)?;
    if s.run.get() != Run::Done {
        return Err(s.diag.post("HY010"));
    }
    if s.cur.get() == Cur::No {
        return Err(s.diag.post("24000"));
    }
    Ok(s)
}

/// A row, or the end of them, shows that there is a cursor.
fn fetched(s: &Stmt, r: Ret) -> Ret {
    if ok(r) || r == NO_DATA {
        s.cur.set(Cur::Open);
    }
    r
}

/// SQLFetch or SQLFetchScroll of an ODBC 2 driver, whose SQLExtendedFetch
/// takes the row count and status arrays as arguments.
fn fetch2(s: &Stmt, how: i16, off: i32) -> Ret {
    let w = s.rows.get();
    // SQL_FETCH_NEXT of a single row: SQLFetch will do.
    if how == 1 && w.array <= 1 || !s.drv.has(driver::EXTENDED_FETCH) {
        if how != 1 {
            return s.diag.post("HYC00");
        }
        let r = call(s, driver::FETCH, &[s.h]);
        put(w.fetched, ok(r) as u32);
        if ok(r) {
            // SQL_ROW_SUCCESS, SQL_ROW_SUCCESS_WITH_INFO
            put(w.status, if r == INFO { 6u16 } else { 0 });
        }
        return r;
    }
    let mut n = 0u32;
    // SQL_FETCH_BOOKMARK: from the bookmark at SQL_ATTR_FETCH_BOOKMARK_PTR.
    let off = if how == 8 && w.bookmark != 0 { peek(w.bookmark) } else { off };
    let status = alloc::vec![0u16; w.array as usize];
    let st = if w.status != 0 { w.status } else { status.as_ptr() as u32 };
    let r = call(s, driver::EXTENDED_FETCH, &[s.h, how as u32, off as u32, &mut n as *mut u32 as u32, st]);
    if r != STILL_EXECUTING {
        put(w.fetched, n);
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFetch(h: u32) -> Ret {
    let s = match may_fetch(h, driver::FETCH) {
        Ok(s) => s,
        Err(r) => return told("SQLFetch", r),
    };
    let r = if s.drv.v3 { call(s, driver::FETCH, &[s.h]) } else { fetch2(s, 1, 0) };
    told("SQLFetch", fetched(s, r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLFetchScroll(h: u32, how: i16, off: i32) -> Ret {
    let s = match may_fetch(h, driver::FETCH_SCROLL) {
        Ok(s) => s,
        Err(r) => return told("SQLFetchScroll", r),
    };
    let r = if s.drv.has(driver::FETCH_SCROLL) {
        call(s, driver::FETCH_SCROLL, &[s.h, how as u32, off as u32])
    } else if s.drv.v3 && how == 1 {
        call(s, driver::FETCH, &[s.h])
    } else if s.drv.v3 {
        s.diag.post("IM001")
    } else {
        fetch2(s, how, off)
    };
    told("SQLFetchScroll", fetched(s, r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLExtendedFetch(h: u32, how: u16, off: i32, count: u32, status: u32) -> Ret {
    let s = match may_fetch(h, driver::EXTENDED_FETCH) {
        Ok(s) => s,
        Err(r) => return told("SQLExtendedFetch", r),
    };
    let r = if s.drv.has(driver::EXTENDED_FETCH) || !s.drv.has(driver::FETCH_SCROLL) {
        call(s, driver::EXTENDED_FETCH, &[s.h, how as u32, off as u32, count, status])
    } else {
        // An ODBC 3 driver's SQLFetchScroll, its attributes the arguments
        // meanwhile: the rowset size (27) is SQL_ROWSET_SIZE's (9), the
        // counts' and status addresses 26 and 25, the bookmark's 16.
        let get = |id: u32| {
            let mut v = 0u32;
            s.drv.call(driver::GET_STMT_ATTR, &[s.h, id, &mut v as *mut u32 as u32, (-4i32) as u32, 0]);
            v
        };
        let set = |id: u32, v: u32| s.drv.call(driver::SET_STMT_ATTR, &[s.h, id, v, 0]);
        let was = [27, 26, 25, 16].map(|i| (i, get(i)));
        let size = get(9);
        set(27, if size == 0 { 1 } else { size });
        set(26, count);
        set(25, status);
        let mut mark = off;
        let off = if how == 8 {
            set(16, &mut mark as *mut i32 as u32);
            0
        } else {
            off
        };
        let r = call(s, driver::FETCH_SCROLL, &[s.h, how as u32, off as u32]);
        if r != ERROR {
            // (Not after an error, whose records these calls would end.)
            was.iter().for_each(|&(i, v)| drop(set(i, v)));
        }
        r
    };
    told("SQLExtendedFetch", fetched(s, r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetPos(h: u32, row: u32, op: u16, lock: u16) -> Ret {
    let s = match may_fetch(h, driver::SET_POS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let r = call(s, driver::SET_POS, &[s.h, row, op as u32, lock as u32]);
    if r == NEED_DATA {
        s.need.set(driver::SET_POS);
    }
    told("SQLSetPos", r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLBulkOperations(h: u32, op: i16) -> Ret {
    let s = match may_fetch(h, driver::BULK_OPERATIONS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    // SQL_ADD is SQLSetPos's in ODBC 2.
    let r = if s.drv.has(driver::BULK_OPERATIONS) || op != 4 { call(s, driver::BULK_OPERATIONS, &[s.h, op as u32]) } else { call(s, driver::SET_POS, &[s.h, 0, 4, 0]) };
    if r == NEED_DATA {
        s.need.set(driver::BULK_OPERATIONS);
    }
    told("SQLBulkOperations", r)
}

// ---- Cursors' names ----

fn set_cursor(e: Enc, h: u32, p: u32, n: i16) -> Ret {
    let f = driver::SET_CURSOR_NAME;
    let s = match enter(h, f) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if p == 0 {
        return s.diag.post("HY009");
    }
    let mut a = alloc::vec![s.h];
    match strings(s, e, f, &[(p, n as i32)]) {
        Ok(v) => a.extend(v),
        Err(r) => return r,
    }
    call(s, f, &a)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetCursorName(h: u32, p: u32, n: i16) -> Ret {
    told("SQLSetCursorName", set_cursor(Enc::A, h, p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetCursorNameW(h: u32, p: u32, n: i16) -> Ret {
    told("SQLSetCursorNameW", set_cursor(Enc::W, h, p, n))
}

fn get_cursor(e: Enc, h: u32, buf: u32, cap: i16, len: u32) -> Ret {
    let f = driver::GET_CURSOR_NAME;
    let s = match enter(h, f) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if cap < 0 {
        return s.diag.post("HY090");
    }
    let mut o = Out::new(e, s.drv.enc(f), Unit::Chars, buf, cap as i32, len, false);
    let a = o.args();
    let r = call(s, f, &[s.h, a[0], a[1], a[2]]);
    o.done(r, &s.diag)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetCursorName(h: u32, buf: u32, cap: i16, len: u32) -> Ret {
    told("SQLGetCursorName", get_cursor(Enc::A, h, buf, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetCursorNameW(h: u32, buf: u32, cap: i16, len: u32) -> Ret {
    told("SQLGetCursorNameW", get_cursor(Enc::W, h, buf, cap, len))
}

// ---- Attributes ----

/// A driver's own attribute given a string.
fn is_text(id: i32, len: i32) -> bool {
    id > 1250 && !(10000..=10014).contains(&id) && (len == NTS || len > 0)
}

fn set_stmt(e: Enc, h: u32, id: i32, val: u32, len: i32) -> Ret {
    let s = match enter(h, driver::SET_STMT_ATTR) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let val = match id {
        // The program's descriptors: the driver's handles (none: the
        // statement's own again).
        10010 | 10011 if val != 0 => match handles::desc(val) {
            Some(d) if d.dbc.h.get() == s.dbc.h.get() => d.h,
            _ => return s.diag.post("HY024"),
        },
        10012 | 10013 => return s.diag.post("HY017"),
        _ => val,
    };
    if s.drv.has(driver::SET_STMT_ATTR) {
        let f = driver::SET_STMT_ATTR;
        if is_text(id, len) && s.drv.enc(f) != e {
            let Ok(t) = text(e, val, len, Unit::Bytes) else { return s.diag.post("HY090") };
            let i = In::of(&t.unwrap_or_default(), s.drv.enc(f), len == NTS, Unit::Bytes);
            return call(s, f, &[s.h, id as u32, i.p, i.len as u32]);
        }
        return call(s, f, &[s.h, id as u32, val, len as u32]);
    }
    // An ODBC 2 driver: what it has no option for is kept for its
    // SQLExtendedFetch and SQLParamOptions.
    let mut w = s.rows.get();
    match id {
        16 => w.bookmark = val,
        21 => w.processed = val,
        22 => w.params = val,
        25 => w.status = val,
        26 => w.fetched = val,
        27 | 9 => w.array = val,
        0..=14 => {}
        _ => return s.diag.post("HYC00"),
    }
    s.rows.set(w);
    match id {
        21 | 22 => {
            if s.drv.has(driver::PARAM_OPTIONS) {
                static NONE: u32 = 0;
                let at = if w.processed != 0 { w.processed } else { &NONE as *const u32 as u32 };
                return call(s, driver::PARAM_OPTIONS, &[s.h, w.params, at]);
            }
            if w.params > 1 { s.diag.post("HYC00") } else { SUCCESS }
        }
        // SQL_ROWSET_SIZE
        27 => call(s, driver::SET_STMT_OPTION, &[s.h, 9, val]),
        16 | 25 | 26 => SUCCESS,
        _ => call(s, driver::SET_STMT_OPTION, &[s.h, id as u32, val]),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetStmtAttr(h: u32, id: i32, val: u32, len: i32) -> Ret {
    told("SQLSetStmtAttr", set_stmt(Enc::A, h, id, val, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetStmtAttrW(h: u32, id: i32, val: u32, len: i32) -> Ret {
    told("SQLSetStmtAttrW", set_stmt(Enc::W, h, id, val, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetStmtOption(h: u32, id: u16, val: u32) -> Ret {
    told("SQLSetStmtOption", set_stmt(Enc::A, h, id as i32, val, 0))
}

fn get_stmt(e: Enc, h: u32, id: i32, val: u32, cap: i32, len: u32) -> Ret {
    let s = match enter(h, driver::GET_STMT_ATTR) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let number = |v: u32| {
        put(val, v);
        put(len, 4u32);
        SUCCESS
    };
    if (10010..=10013).contains(&id) {
        if !s.drv.v3 {
            return s.diag.post("IM001");
        }
        let mut d = 0u32;
        // SQL_IS_POINTER
        let r = call(s, driver::GET_STMT_ATTR, &[s.h, id as u32, &mut d as *mut u32 as u32, (-4i32) as u32, 0]);
        if ok(r) {
            number(handles::desc_for(s, d));
        }
        return r;
    }
    if s.drv.has(driver::GET_STMT_ATTR) {
        let f = driver::GET_STMT_ATTR;
        // (Only the driver knows which of its own are strings; those go
        // as they are.)
        let _ = e;
        return call(s, f, &[s.h, id as u32, val, cap as u32, len]);
    }
    let w = s.rows.get();
    match id {
        16 => number(w.bookmark),
        21 => number(w.processed),
        22 => number(w.params),
        25 => number(w.status),
        26 => number(w.fetched),
        27 => number(w.array),
        0..=14 => {
            let r = call(s, driver::GET_STMT_OPTION, &[s.h, id as u32, val]);
            if ok(r) {
                put(len, 4u32);
            }
            r
        }
        _ => s.diag.post("HYC00"),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetStmtAttr(h: u32, id: i32, val: u32, cap: i32, len: u32) -> Ret {
    told("SQLGetStmtAttr", get_stmt(Enc::A, h, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetStmtAttrW(h: u32, id: i32, val: u32, cap: i32, len: u32) -> Ret {
    told("SQLGetStmtAttrW", get_stmt(Enc::W, h, id, val, cap, len))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetStmtOption(h: u32, id: u16, val: u32) -> Ret {
    told("SQLGetStmtOption", get_stmt(Enc::A, h, id as i32, val, 0, 0))
}

/// ODBC 2's arrays of parameters.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLParamOptions(h: u32, n: u32, at: u32) -> Ret {
    let s = match enter(h, driver::PARAM_OPTIONS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.drv.has(driver::PARAM_OPTIONS) {
        return told("SQLParamOptions", call(s, driver::PARAM_OPTIONS, &[s.h, n, at]));
    }
    // SQL_ATTR_PARAMSET_SIZE, SQL_ATTR_PARAMS_PROCESSED_PTR
    let r = set_stmt(Enc::A, h, 22, n, 0);
    told("SQLParamOptions", if ok(r) { set_stmt(Enc::A, h, 21, at, 0) } else { r })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetScrollOptions(h: u32, conc: u16, keyset: i32, rows: u16) -> Ret {
    let s = match enter(h, driver::SET_SCROLL_OPTIONS) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if s.run.get() != Run::No {
        return s.diag.post("HY010");
    }
    if s.drv.has(driver::SET_SCROLL_OPTIONS) {
        return told("SQLSetScrollOptions", call(s, driver::SET_SCROLL_OPTIONS, &[s.h, conc as u32, keyset as u32, rows as u32]));
    }
    // SQL_SCROLL_FORWARD_ONLY 0, _KEYSET_DRIVEN -1, _DYNAMIC -2, _STATIC
    // -3, or a keyset's size: SQL_CURSOR_TYPE's 0, 1, 2, 3.
    let ty = match keyset {
        0 => 0,
        -2 => 2,
        -3 => 3,
        -1 | 1.. => 1,
        _ => return s.diag.post("HY107"),
    };
    let mut l = alloc::vec![(6, ty), (7, conc as u32), (9, rows as u32)];
    if keyset > 0 {
        l.push((8, keyset as u32));
    }
    for (id, v) in l {
        let r = set_stmt(Enc::A, h, id, v, 0);
        if !ok(r) {
            return r;
        }
    }
    told("SQLSetScrollOptions", SUCCESS)
}
