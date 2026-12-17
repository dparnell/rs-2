//! Databases, views, records, summary information, MsiFormatRecord.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use msi::db::Value;
use msi::summary::{Prop, Summary};
use msi::{Database, Record, View};

use crate::win::*;
use crate::*;

pub const MSI_NULL_INTEGER: i32 = i32::MIN;

/// Read a whole file (the package).
pub fn read_file(path: &str) -> Option<Vec<u8>> {
    let w = wz(path);
    let h = unsafe { CreateFileW(w.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == 0xFFFF_FFFF {
        return None;
    }
    let size = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let mut v = alloc::vec![0u8; size as usize];
    let mut got = 0u32;
    let mut at = 0usize;
    while at < v.len() {
        let ok = unsafe { ReadFile(h, v.as_mut_ptr().add(at), (v.len() - at) as u32, &mut got, 0) };
        if ok == 0 || got == 0 {
            break;
        }
        at += got as usize;
    }
    unsafe { CloseHandle(h) };
    (at == v.len()).then_some(v)
}

pub fn write_file(path: &str, data: &[u8]) -> bool {
    let w = wz(path);
    let h = unsafe { CreateFileW(w.as_ptr(), 0x4000_0000, 0, 0, 2, 0, 0) };
    if h == 0xFFFF_FFFF {
        return false;
    }
    let mut n = 0u32;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut n, 0) } != 0 && n as usize == data.len();
    unsafe { CloseHandle(h) };
    ok
}

// ---- Databases ----

fn open_database(path: Option<String>, persist: usize) -> Result<u32, u32> {
    let path = path.ok_or(ERROR_INVALID_PARAMETER)?;
    // szPersist: MSIDBOPEN_* as a small number, or an output path
    // (opened read-only then, committed to that path).
    let (mode, out) = if persist < 0x10000 {
        (persist as u32, path.clone())
    } else {
        let p = unsafe { from_w(persist as *const u16) }.unwrap_or_default();
        (1, p)
    };
    let mode = mode & 0xff; // MSIDBOPEN_PATCHFILE is 32/sizeof(TCHAR)
    let db = if mode == 3 || mode == 4 {
        Database::default()
    } else {
        let bytes = read_file(&path).ok_or(ERROR_OPEN_FAILED)?;
        Database::open(&bytes).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?
    };
    let mut db = db;
    if mode == 3 || mode == 4 {
        db.codepage = 0;
        db.summary.props.insert(msi::summary::PID_CODEPAGE, Prop::I2(1252));
    }
    Ok(STATE.with(|st| {
        let i = st.next_db;
        st.next_db += 1;
        st.dbs.insert(i, OwnDb { db, path: out, mode });
        st.add(Obj::Db(DbRef::Own(i)))
    }))
}

unsafe fn persist_arg_a(p: *const u8) -> (usize, Option<Vec<u16>>) {
    if (p as usize) < 0x10000 {
        (p as usize, None)
    } else {
        let w = wz(&unsafe { from_a(p) }.unwrap_or_default());
        (0, Some(w))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenDatabaseW(path: *const u16, persist: *const u16, out: *mut u32) -> u32 {
    crate::clear(out);
    crate::api("MsiOpenDatabaseW", format_args!("{:x} {:x} {:x}", path as usize, persist as usize, out as usize));
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match open_database(unsafe { from_w(path) }, persist as usize) {
        Ok(h) => {
            unsafe { *out = h };
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenDatabaseA(path: *const u8, persist: *const u8, out: *mut u32) -> u32 {
    crate::clear(out);
    crate::api("MsiOpenDatabaseA", format_args!("{:x} {:x} {:x}", path as usize, persist as usize, out as usize));
    let w = wz(&unsafe { from_a(path) }.unwrap_or_default());
    let (n, p) = unsafe { persist_arg_a(persist) };
    let pp = match &p {
        Some(v) => v.as_ptr(),
        None => n as *const u16,
    };
    unsafe { MsiOpenDatabaseW(if path.is_null() { core::ptr::null() } else { w.as_ptr() }, pp, out) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiDatabaseCommit(h: u32) -> u32 {
    crate::api("MsiDatabaseCommit", format_args!("{:x}", h as usize));
    let job = STATE.with(|st| {
        let r = st.db_of(h)?;
        match r {
            DbRef::Own(i) => {
                let d = st.dbs.get(&i)?;
                if d.mode == 0 {
                    return Some(None);
                }
                Some(Some((d.path.clone(), d.db.save())))
            }
            DbRef::Session(_) => Some(None),
        }
    });
    match job {
        None => ERROR_INVALID_HANDLE,
        Some(None) => ERROR_SUCCESS,
        Some(Some((path, bytes))) => {
            if write_file(&path, &bytes) {
                ERROR_SUCCESS
            } else {
                ERROR_FUNCTION_FAILED
            }
        }
    }
}

/// MSIDBSTATE_READ 0, MSIDBSTATE_WRITE 1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiGetDatabaseState(h: u32) -> i32 {
    crate::api("MsiGetDatabaseState", format_args!("{:x}", h as usize));
    STATE.with(|st| match st.db_of(h) {
        Some(DbRef::Own(i)) => (st.dbs.get(&i).map(|d| d.mode).unwrap_or(0) != 0) as i32,
        Some(DbRef::Session(_)) => 0,
        None => -1,
    })
}

fn open_view(h: u32, q: Option<String>, out: *mut u32) -> u32 {
    crate::clear(out);
    let Some(q) = q else { return ERROR_INVALID_PARAMETER };
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(r) = st.db_of(h) else { return ERROR_INVALID_HANDLE };
        let Some(db) = st.db(r) else { return ERROR_INVALID_HANDLE_STATE };
        match View::open(db, &q) {
            Ok(v) => {
                let hv = st.add(Obj::View { db: r, view: v, error: None });
                unsafe { *out = hv };
                ERROR_SUCCESS
            }
            Err(e) => e,
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseOpenViewW(h: u32, q: *const u16, out: *mut u32) -> u32 {
    crate::api("MsiDatabaseOpenViewW", format_args!("{:x} {:x} {:x}", h as usize, q as usize, out as usize));
    open_view(h, unsafe { from_w(q) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseOpenViewA(h: u32, q: *const u8, out: *mut u32) -> u32 {
    crate::api("MsiDatabaseOpenViewA", format_args!("{:x} {:x} {:x}", h as usize, q as usize, out as usize));
    open_view(h, unsafe { from_a(q) }, out)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiViewExecute(hv: u32, hrec: u32) -> u32 {
    crate::api("MsiViewExecute", format_args!("{:x} {:x}", hv as usize, hrec as usize));
    STATE.with(|st| {
        let params: Vec<Value> = match st.record(hrec) {
            Some(r) => r.fields.iter().skip(1).cloned().collect(),
            None => Vec::new(),
        };
        let Some(Obj::View { db, .. }) = st.handles.get(&hv) else { return ERROR_INVALID_HANDLE };
        let dbr = *db;
        // Take the view out to borrow the database beside it.
        let Some(Obj::View { view: mut v, error, .. }) = st.handles.remove(&hv) else { return ERROR_INVALID_HANDLE };
        let r = match st.db(dbr) {
            Some(d) => v.execute(d, &params).err().unwrap_or(ERROR_SUCCESS),
            None => ERROR_INVALID_HANDLE_STATE,
        };
        st.handles.insert(hv, Obj::View { db: dbr, view: v, error });
        r
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiViewFetch(hv: u32, out: *mut u32) -> u32 {
    crate::clear(out);
    crate::api("MsiViewFetch", format_args!("{:x} {:x}", hv as usize, out as usize));
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(Obj::View { db, .. }) = st.handles.get(&hv) else { return ERROR_INVALID_HANDLE };
        let dbr = *db;
        let Some(Obj::View { view: mut v, error, .. }) = st.handles.remove(&hv) else { return ERROR_INVALID_HANDLE };
        let r = match st.db(dbr) {
            Some(d) => match v.fetch(d) {
                Ok(mut rec) => {
                    // Stream fields carry their data.
                    for i in 1..rec.fields.len() {
                        if let Value::Stream(n) = &rec.fields[i] {
                            if let Some(data) = d.streams.get(n) {
                                rec.data.insert(i, data.clone());
                            }
                        }
                    }
                    Ok(rec)
                }
                Err(e) => Err(e),
            },
            None => Err(ERROR_INVALID_HANDLE_STATE),
        };
        st.handles.insert(hv, Obj::View { db: dbr, view: v, error });
        match r {
            Ok(rec) => {
                let h = st.add(Obj::Record(rec));
                unsafe { *out = h };
                ERROR_SUCCESS
            }
            Err(e) => e,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiViewClose(hv: u32) -> u32 {
    crate::api("MsiViewClose", format_args!("{:x}", hv as usize));
    STATE.with(|st| match st.handles.get_mut(&hv) {
        Some(Obj::View { view, .. }) => {
            view.executed = false;
            view.pos = 0;
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiViewModify(hv: u32, mode: i32, hrec: u32) -> u32 {
    crate::api("MsiViewModify", format_args!("{:x} {:x} {:x}", hv as usize, mode as usize, hrec as usize));
    STATE.with(|st| {
        let Some(mut rec) = st.record(hrec).cloned() else { return ERROR_INVALID_HANDLE };
        let Some(Obj::View { db, .. }) = st.handles.get(&hv) else { return ERROR_INVALID_HANDLE };
        let dbr = *db;
        let Some(Obj::View { view: mut v, .. }) = st.handles.remove(&hv) else { return ERROR_INVALID_HANDLE };
        let r = match st.db(dbr) {
            Some(d) => {
                let r = v.modify(d, mode, &mut rec);
                // Stream data from the record goes to the database.
                if r.is_ok() {
                    if let Some(t) = v.first_table().map(|s| s.to_string()) {
                        for (i, data) in &rec.data {
                            if let Some(&(0, ci)) = v.cols.get(i - 1) {
                                if let Some(tab) = d.tables.get(&t) {
                                    let key: Vec<Value> = tab.keys().iter().filter_map(|&k| v.cols.iter().position(|&c| c == (0, k)).map(|p| rec.get(p + 1).clone())).collect();
                                    if let Some(row) = tab.find(&key) {
                                        let name = tab.stream_name(&t, &tab.rows[row]);
                                        d.streams.insert(name.clone(), data.clone());
                                        d.tables.get_mut(&t).unwrap().rows[row][ci] = Value::Stream(name);
                                    }
                                }
                            }
                        }
                    }
                }
                r
            }
            None => Err(ERROR_INVALID_HANDLE_STATE),
        };
        let err = r.err().map(|e| (e, String::new()));
        st.handles.insert(hv, Obj::View { db: dbr, view: v, error: err });
        if let Some(Obj::Record(x)) = st.handles.get_mut(&hrec) {
            *x = rec;
        }
        r.err().unwrap_or(ERROR_SUCCESS)
    })
}

/// MSICOLINFO_NAMES 0, MSICOLINFO_TYPES 1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiViewGetColumnInfo(hv: u32, kind: u32, out: *mut u32) -> u32 {
    crate::clear(out);
    crate::api("MsiViewGetColumnInfo", format_args!("{:x} {:x} {:x}", hv as usize, kind as usize, out as usize));
    if out.is_null() || kind > 1 {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(Obj::View { view, .. }) = st.handles.get(&hv) else { return ERROR_INVALID_HANDLE };
        let mut r = Record::new(view.col_info.len());
        for (i, c) in view.col_info.iter().enumerate() {
            r.fields[i + 1] = Value::Str(if kind == 0 { c.name.clone() } else { col_type_text(c) });
        }
        let h = st.add(Obj::Record(r));
        unsafe { *out = h };
        ERROR_SUCCESS
    })
}

/// "s72", "L0", "i2", "v0", "I4"...: the column type as MSI writes it.
fn col_type_text(c: &msi::db::Column) -> String {
    let w = c.ty & 0xff;
    let letter = if c.is_stream() {
        'v'
    } else if c.ty & msi::db::T_STRING != 0 {
        if c.ty & msi::db::T_LOCALIZABLE != 0 { 'l' } else { 's' }
    } else {
        'i'
    };
    let letter = if c.nullable() { letter.to_ascii_uppercase() } else { letter };
    alloc::format!("{}{}", letter, w)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiViewGetErrorW(hv: u32, buf: *mut u16, pcch: *mut u32) -> i32 {
    crate::api("MsiViewGetErrorW", format_args!("{:x} {:x} {:x}", hv as usize, buf as usize, pcch as usize));
    let (e, col) = STATE.with(|st| match st.handles.get(&hv) {
        Some(Obj::View { error, .. }) => error.clone().unwrap_or((0, String::new())),
        _ => (u32::MAX, String::new()),
    });
    if e == u32::MAX {
        return -1;
    }
    unsafe { out_w(&col, buf, pcch) };
    if e == 0 { 0 } else { 1 } // MSIDBERROR_NOERROR / FUNCTIONERROR
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiViewGetErrorA(hv: u32, buf: *mut u8, pcch: *mut u32) -> i32 {
    crate::api("MsiViewGetErrorA", format_args!("{:x} {:x} {:x}", hv as usize, buf as usize, pcch as usize));
    let (e, col) = STATE.with(|st| match st.handles.get(&hv) {
        Some(Obj::View { error, .. }) => error.clone().unwrap_or((0, String::new())),
        _ => (u32::MAX, String::new()),
    });
    if e == u32::MAX {
        return -1;
    }
    unsafe { out_a(&col, buf, pcch) };
    if e == 0 { 0 } else { 1 }
}

fn primary_keys(h: u32, table: Option<String>, out: *mut u32) -> u32 {
    crate::clear(out);
    let Some(t) = table else { return ERROR_INVALID_PARAMETER };
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(r) = st.db_of(h) else { return ERROR_INVALID_HANDLE };
        let Some(db) = st.db(r) else { return ERROR_INVALID_HANDLE_STATE };
        let Some(tab) = db.tables.get(&t) else { return msi::sql::ERROR_INVALID_TABLE };
        let keys: Vec<String> = tab.keys().iter().map(|&k| tab.cols[k].name.clone()).collect();
        let mut rec = Record::new(keys.len());
        rec.fields[0] = Value::Str(t.clone());
        for (i, k) in keys.into_iter().enumerate() {
            rec.fields[i + 1] = Value::Str(k);
        }
        let hr = st.add(Obj::Record(rec));
        unsafe { *out = hr };
        ERROR_SUCCESS
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseGetPrimaryKeysW(h: u32, t: *const u16, out: *mut u32) -> u32 {
    crate::api("MsiDatabaseGetPrimaryKeysW", format_args!("{:x} {:x} {:x}", h as usize, t as usize, out as usize));
    primary_keys(h, unsafe { from_w(t) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseGetPrimaryKeysA(h: u32, t: *const u8, out: *mut u32) -> u32 {
    crate::api("MsiDatabaseGetPrimaryKeysA", format_args!("{:x} {:x} {:x}", h as usize, t as usize, out as usize));
    primary_keys(h, unsafe { from_a(t) }, out)
}

/// MSICONDITION_TRUE (persistent), FALSE (temporary), NONE (no table).
fn persistent(h: u32, t: Option<String>) -> i32 {
    let Some(t) = t else { return 3 };
    STATE.with(|st| {
        let Some(r) = st.db_of(h) else { return 3 };
        let Some(db) = st.db(r) else { return 3 };
        match db.tables.get(&t) {
            Some(tab) => (!tab.temporary) as i32,
            None => 2,
        }
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseIsTablePersistentW(h: u32, t: *const u16) -> i32 {
    crate::api("MsiDatabaseIsTablePersistentW", format_args!("{:x} {:x}", h as usize, t as usize));
    persistent(h, unsafe { from_w(t) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseIsTablePersistentA(h: u32, t: *const u8) -> i32 {
    crate::api("MsiDatabaseIsTablePersistentA", format_args!("{:x} {:x}", h as usize, t as usize));
    persistent(h, unsafe { from_a(t) })
}

fn apply_transform(_h: u32, path: Option<String>, _cond: i32) -> u32 {
    // Transforms are not applied yet (a package's own ":lang" ones are
    // only language changes).
    trace(&alloc::format!("MsiDatabaseApplyTransform {:?}: not supported", path));
    ERROR_FUNCTION_FAILED
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseApplyTransformW(h: u32, p: *const u16, cond: i32) -> u32 {
    crate::api("MsiDatabaseApplyTransformW", format_args!("{:x} {:x} {:x}", h as usize, p as usize, cond as usize));
    apply_transform(h, unsafe { from_w(p) }, cond)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseApplyTransformA(h: u32, p: *const u8, cond: i32) -> u32 {
    crate::api("MsiDatabaseApplyTransformA", format_args!("{:x} {:x} {:x}", h as usize, p as usize, cond as usize));
    apply_transform(h, unsafe { from_a(p) }, cond)
}

// ---- Records ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiCreateRecord(n: u32) -> u32 {
    crate::api("MsiCreateRecord", format_args!("{:x}", n as usize));
    if n > 65535 {
        return 0;
    }
    STATE.with(|st| st.add(Obj::Record(Record::new(n as usize))))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordGetFieldCount(h: u32) -> u32 {
    crate::api("MsiRecordGetFieldCount", format_args!("{:x}", h as usize));
    STATE.with(|st| st.record(h).map(|r| r.count() as u32).unwrap_or(u32::MAX))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordGetInteger(h: u32, f: u32) -> i32 {
    crate::api("MsiRecordGetInteger", format_args!("{:x} {:x}", h as usize, f as usize));
    STATE.with(|st| match st.record(h).map(|r| r.get(f as usize).clone()) {
        Some(Value::Int(i)) => i,
        Some(Value::Str(s)) => s.trim().parse().unwrap_or(MSI_NULL_INTEGER),
        _ => MSI_NULL_INTEGER,
    })
}

fn record_text(h: u32, f: u32) -> Result<String, u32> {
    STATE.with(|st| match st.record(h) {
        Some(r) => {
            if f as usize > r.count() {
                return Ok(String::new());
            }
            Ok(r.get(f as usize).to_text())
        }
        None => Err(ERROR_INVALID_HANDLE),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordGetStringW(h: u32, f: u32, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiRecordGetStringW", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match record_text(h, f) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordGetStringA(h: u32, f: u32, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiRecordGetStringA", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match record_text(h, f) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}

fn set_field(h: u32, f: u32, v: Value) -> u32 {
    STATE.with(|st| match st.record(h) {
        Some(r) => {
            if r.set(f as usize, v) { ERROR_SUCCESS } else { ERROR_INVALID_PARAMETER }
        }
        None => ERROR_INVALID_HANDLE,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordSetStringW(h: u32, f: u32, s: *const u16) -> u32 {
    crate::api("MsiRecordSetStringW", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    let v = unsafe { from_w(s) }.filter(|s| !s.is_empty()).map(Value::Str).unwrap_or(Value::Null);
    set_field(h, f, v)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordSetStringA(h: u32, f: u32, s: *const u8) -> u32 {
    crate::api("MsiRecordSetStringA", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    let v = unsafe { from_a(s) }.filter(|s| !s.is_empty()).map(Value::Str).unwrap_or(Value::Null);
    set_field(h, f, v)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordSetInteger(h: u32, f: u32, i: i32) -> u32 {
    crate::api("MsiRecordSetInteger", format_args!("{:x} {:x} {:x}", h as usize, f as usize, i as usize));
    set_field(h, f, if i == MSI_NULL_INTEGER { Value::Null } else { Value::Int(i) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordIsNull(h: u32, f: u32) -> i32 {
    crate::api("MsiRecordIsNull", format_args!("{:x} {:x}", h as usize, f as usize));
    STATE.with(|st| match st.record(h) {
        Some(r) => (f as usize > r.count() || r.get(f as usize).is_null()) as i32,
        None => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordDataSize(h: u32, f: u32) -> u32 {
    crate::api("MsiRecordDataSize", format_args!("{:x} {:x}", h as usize, f as usize));
    STATE.with(|st| match st.record(h) {
        Some(r) => match r.get(f as usize) {
            Value::Null => 0,
            Value::Int(_) => 4,
            Value::Str(s) => s.encode_utf16().count() as u32,
            Value::Stream(_) => r.data.get(&(f as usize)).map(|d| d.len() as u32).unwrap_or(0),
        },
        None => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiRecordClearData(h: u32) -> u32 {
    crate::api("MsiRecordClearData", format_args!("{:x}", h as usize));
    STATE.with(|st| match st.record(h) {
        Some(r) => {
            for f in r.fields.iter_mut() {
                *f = Value::Null;
            }
            r.data.clear();
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    })
}

/// MsiRecordReadStream: reads on from where the last read ended.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordReadStream(h: u32, f: u32, buf: *mut u8, pcb: *mut u32) -> u32 {
    crate::api("MsiRecordReadStream", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcb as usize));
    if pcb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(r) = st.record(h) else { return ERROR_INVALID_HANDLE };
        let f = f as usize;
        if !matches!(r.get(f), Value::Stream(_)) && !r.data.contains_key(&f) {
            return if r.get(f).is_null() { ERROR_SUCCESS } else { ERROR_DATATYPE_MISMATCH };
        }
        let Some(d) = r.data.get_mut(&f) else {
            unsafe { *pcb = 0 };
            return ERROR_SUCCESS;
        };
        if buf.is_null() {
            unsafe { *pcb = d.len() as u32 };
            return ERROR_SUCCESS;
        }
        let n = (unsafe { *pcb } as usize).min(d.len());
        unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), buf, n) };
        d.drain(..n);
        unsafe { *pcb = n as u32 };
        ERROR_SUCCESS
    })
}

fn set_stream(h: u32, f: u32, path: Option<String>) -> u32 {
    let data = match path {
        Some(p) => match read_file(&p) {
            Some(d) => d,
            None => return ERROR_OPEN_FAILED,
        },
        None => return ERROR_INVALID_PARAMETER,
    };
    STATE.with(|st| match st.record(h) {
        Some(r) => {
            if !r.set(f as usize, Value::Stream(String::from("?"))) {
                return ERROR_INVALID_PARAMETER;
            }
            r.data.insert(f as usize, data);
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordSetStreamW(h: u32, f: u32, p: *const u16) -> u32 {
    crate::api("MsiRecordSetStreamW", format_args!("{:x} {:x} {:x}", h as usize, f as usize, p as usize));
    set_stream(h, f, unsafe { from_w(p) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiRecordSetStreamA(h: u32, f: u32, p: *const u8) -> u32 {
    crate::api("MsiRecordSetStreamA", format_args!("{:x} {:x} {:x}", h as usize, f as usize, p as usize));
    set_stream(h, f, unsafe { from_a(p) })
}

/// MsiFormatRecord with a session's properties (or only the fields).
fn format_record(hinstall: u32, hrec: u32) -> Result<String, u32> {
    STATE.with(|st| {
        let rec = st.record(hrec).cloned().ok_or(ERROR_INVALID_HANDLE)?;
        match st.session(hinstall) {
            Some(se) => Ok(msi::format::format_record(&se.ctx(None), &rec)),
            None => Ok(msi::format::format_record(&msi::format::NoLookup, &rec)),
        }
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiFormatRecordW(hi: u32, hr: u32, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiFormatRecordW", format_args!("{:x} {:x} {:x} {:x}", hi as usize, hr as usize, buf as usize, pcch as usize));
    match format_record(hi, hr) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiFormatRecordA(hi: u32, hr: u32, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiFormatRecordA", format_args!("{:x} {:x} {:x} {:x}", hi as usize, hr as usize, buf as usize, pcch as usize));
    match format_record(hi, hr) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiGetLastErrorRecord() -> u32 {
    crate::api("MsiGetLastErrorRecord", format_args!(""));
    STATE.with(|st| match st.last_error.take() {
        Some(r) => st.add(Obj::Record(r)),
        None => 0,
    })
}

// ---- Summary information ----

fn summary(hdb: u32, path: Option<String>, _updates: u32, out: *mut u32) -> u32 {
    crate::clear(out);
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (db, sum) = if hdb != 0 {
        match STATE.with(|st| {
            let r = st.db_of(hdb)?;
            let s = st.db(r)?.summary.clone();
            Some((r, s))
        }) {
            Some((r, s)) => (Some(r), s),
            None => return ERROR_INVALID_HANDLE,
        }
    } else {
        let Some(p) = path else { return ERROR_INVALID_PARAMETER };
        let Some(bytes) = read_file(&p) else { return ERROR_OPEN_FAILED };
        let Some(st_) = msi::cfb::read(&bytes) else { return ERROR_INSTALL_PACKAGE_INVALID };
        let s = st_.streams.get("\u{5}SummaryInformation").and_then(|d| Summary::read(d)).unwrap_or_default();
        (None, s)
    };
    let h = STATE.with(|st| st.add(Obj::Summary { db, sum }));
    unsafe { *out = h };
    ERROR_SUCCESS
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetSummaryInformationW(hdb: u32, p: *const u16, n: u32, out: *mut u32) -> u32 {
    crate::api("MsiGetSummaryInformationW", format_args!("{:x} {:x} {:x} {:x}", hdb as usize, p as usize, n as usize, out as usize));
    summary(hdb, unsafe { from_w(p) }, n, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetSummaryInformationA(hdb: u32, p: *const u8, n: u32, out: *mut u32) -> u32 {
    crate::api("MsiGetSummaryInformationA", format_args!("{:x} {:x} {:x} {:x}", hdb as usize, p as usize, n as usize, out as usize));
    summary(hdb, unsafe { from_a(p) }, n, out)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSummaryInfoGetPropertyCount(h: u32, n: *mut u32) -> u32 {
    crate::api("MsiSummaryInfoGetPropertyCount", format_args!("{:x} {:x}", h as usize, n as usize));
    STATE.with(|st| match st.handles.get(&h) {
        Some(Obj::Summary { sum, .. }) => {
            if !n.is_null() {
                unsafe { *n = sum.props.len() as u32 };
            }
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    })
}

fn summary_get(h: u32, pid: u32) -> Result<Option<Prop>, u32> {
    STATE.with(|st| match st.handles.get(&h) {
        Some(Obj::Summary { sum, .. }) => Ok(sum.props.get(&pid).cloned()),
        _ => Err(ERROR_INVALID_HANDLE),
    })
}

/// VT_EMPTY 0, VT_I2 2, VT_I4 3, VT_LPSTR 30, VT_FILETIME 64.
unsafe fn summary_out(p: Option<Prop>, ty: *mut u32, int: *mut i32, ft: *mut u64) -> Option<String> {
    let set = |t: u32| {
        if !ty.is_null() {
            unsafe { *ty = t };
        }
    };
    match p {
        None => {
            set(0);
            None
        }
        Some(Prop::I2(i)) => {
            set(2);
            if !int.is_null() {
                unsafe { *int = i as i32 };
            }
            None
        }
        Some(Prop::I4(i)) => {
            set(3);
            if !int.is_null() {
                unsafe { *int = i };
            }
            None
        }
        Some(Prop::FileTime(t)) => {
            set(64);
            if !ft.is_null() {
                unsafe { *ft = t };
            }
            None
        }
        Some(Prop::Str(s)) => {
            set(30);
            Some(s)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSummaryInfoGetPropertyW(h: u32, pid: u32, ty: *mut u32, int: *mut i32, ft: *mut u64, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiSummaryInfoGetPropertyW", format_args!("{:x} {:x} {:x} {:x} {:x} {:x} {:x}", h as usize, pid as usize, ty as usize, int as usize, ft as usize, buf as usize, pcch as usize));
    match summary_get(h, pid) {
        Ok(p) => match unsafe { summary_out(p, ty, int, ft) } {
            Some(s) => unsafe { out_w(&s, buf, pcch) },
            None => ERROR_SUCCESS,
        },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSummaryInfoGetPropertyA(h: u32, pid: u32, ty: *mut u32, int: *mut i32, ft: *mut u64, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiSummaryInfoGetPropertyA", format_args!("{:x} {:x} {:x} {:x} {:x} {:x} {:x}", h as usize, pid as usize, ty as usize, int as usize, ft as usize, buf as usize, pcch as usize));
    match summary_get(h, pid) {
        Ok(p) => match unsafe { summary_out(p, ty, int, ft) } {
            Some(s) => unsafe { out_a(&s, buf, pcch) },
            None => ERROR_SUCCESS,
        },
        Err(e) => e,
    }
}

fn summary_set(h: u32, pid: u32, ty: u32, int: i32, ft: *const u64, s: Option<String>) -> u32 {
    let p = match ty {
        2 => Prop::I2(int as i16),
        3 => Prop::I4(int),
        30 => Prop::Str(s.unwrap_or_default()),
        64 => Prop::FileTime(if ft.is_null() { 0 } else { unsafe { *ft } }),
        _ => return ERROR_DATATYPE_MISMATCH,
    };
    STATE.with(|st| match st.handles.get_mut(&h) {
        Some(Obj::Summary { sum, .. }) => {
            sum.props.insert(pid, p);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSummaryInfoSetPropertyW(h: u32, pid: u32, ty: u32, int: i32, ft: *const u64, s: *const u16) -> u32 {
    crate::api("MsiSummaryInfoSetPropertyW", format_args!("{:x} {:x} {:x} {:x} {:x} {:x}", h as usize, pid as usize, ty as usize, int as usize, ft as usize, s as usize));
    summary_set(h, pid, ty, int, ft, unsafe { from_w(s) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSummaryInfoSetPropertyA(h: u32, pid: u32, ty: u32, int: i32, ft: *const u64, s: *const u8) -> u32 {
    crate::api("MsiSummaryInfoSetPropertyA", format_args!("{:x} {:x} {:x} {:x} {:x} {:x}", h as usize, pid as usize, ty as usize, int as usize, ft as usize, s as usize));
    summary_set(h, pid, ty, int, ft, unsafe { from_a(s) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSummaryInfoPersist(h: u32) -> u32 {
    crate::api("MsiSummaryInfoPersist", format_args!("{:x}", h as usize));
    STATE.with(|st| {
        let (db, sum) = match st.handles.get(&h) {
            Some(Obj::Summary { db, sum }) => (*db, sum.clone()),
            _ => return ERROR_INVALID_HANDLE,
        };
        match db.and_then(|r| st.db(r)) {
            Some(d) => {
                d.summary = sum;
                ERROR_SUCCESS
            }
            None => ERROR_FUNCTION_FAILED,
        }
    })
}

/// MsiDatabaseExport: a table as an IDT text file (tab-separated: the
/// column names, types, the table and keys, then rows).
fn export(h: u32, table: Option<String>, folder: Option<String>, file: Option<String>) -> u32 {
    let (Some(t), Some(dir), Some(f)) = (table, folder, file) else { return ERROR_INVALID_PARAMETER };
    let text = STATE.with(|st| {
        let r = st.db_of(h)?;
        let db = st.db(r)?;
        let tab = db.tables.get(&t)?;
        let mut s = String::new();
        let names: Vec<&str> = tab.cols.iter().map(|c| c.name.as_str()).collect();
        s.push_str(&names.join("\t"));
        s.push_str("\r\n");
        let types: Vec<String> = tab.cols.iter().map(col_type_text).collect();
        s.push_str(&types.join("\t"));
        s.push_str("\r\n");
        s.push_str(&t);
        for k in tab.keys() {
            s.push('\t');
            s.push_str(&tab.cols[k].name);
        }
        s.push_str("\r\n");
        for row in &tab.rows {
            let vals: Vec<String> = row.iter().map(|v| v.to_text().replace('\r', "\x11").replace('\n', "\x19").replace('\t', "\x10")).collect();
            s.push_str(&vals.join("\t"));
            s.push_str("\r\n");
        }
        Some(s)
    });
    let Some(text) = text else { return ERROR_INVALID_HANDLE };
    let path = alloc::format!("{}\\{}", dir.trim_end_matches('\\'), f);
    if write_file(&path, &msi::db::encode(1252, &text)) { ERROR_SUCCESS } else { ERROR_FUNCTION_FAILED }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseExportW(h: u32, t: *const u16, d: *const u16, f: *const u16) -> u32 {
    crate::api("MsiDatabaseExportW", format_args!("{:x} {:x} {:x} {:x}", h as usize, t as usize, d as usize, f as usize));
    export(h, unsafe { from_w(t) }, unsafe { from_w(d) }, unsafe { from_w(f) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDatabaseExportA(h: u32, t: *const u8, d: *const u8, f: *const u8) -> u32 {
    crate::api("MsiDatabaseExportA", format_args!("{:x} {:x} {:x} {:x}", h as usize, t as usize, d as usize, f as usize));
    export(h, unsafe { from_a(t) }, unsafe { from_a(d) }, unsafe { from_a(f) })
}

