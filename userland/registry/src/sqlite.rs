//! SQLite (sqlite/, built into the DLL by build.rs): the memory it asks
//! for, the calls the registry makes and a connection with its prepared
//! statements kept.

use alloc::vec::Vec;
use core::ffi::c_void;

pub const SQLITE_OK: i32 = 0;
pub const SQLITE_ROW: i32 = 100;
pub const SQLITE_DONE: i32 = 101;
const SQLITE_OPEN_READWRITE: i32 = 2;
const SQLITE_OPEN_CREATE: i32 = 4;
/// SQLITE_TRANSIENT: SQLite copies what is bound.
const TRANSIENT: isize = -1;

unsafe extern "C" {
    fn sqlite3_open_v2(name: *const u8, db: *mut *mut c_void, flags: i32, vfs: *const u8) -> i32;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: i32) -> i32;
    fn sqlite3_exec(db: *mut c_void, sql: *const u8, cb: usize, arg: usize, err: usize) -> i32;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const u8, n: i32, st: *mut *mut c_void, tail: usize) -> i32;
    fn sqlite3_reset(st: *mut c_void) -> i32;
    fn sqlite3_clear_bindings(st: *mut c_void) -> i32;
    fn sqlite3_step(st: *mut c_void) -> i32;
    fn sqlite3_bind_blob(st: *mut c_void, i: i32, p: *const u8, n: i32, d: isize) -> i32;
    fn sqlite3_bind_int64(st: *mut c_void, i: i32, v: i64) -> i32;
    fn sqlite3_column_int64(st: *mut c_void, i: i32) -> i64;
    fn sqlite3_column_blob(st: *mut c_void, i: i32) -> *const u8;
    fn sqlite3_column_bytes(st: *mut c_void, i: i32) -> i32;
    fn sqlite3_changes(db: *mut c_void) -> i32;
    fn sqlite3_get_autocommit(db: *mut c_void) -> i32;
    fn sqlite3_errmsg(db: *mut c_void) -> *const u8;
}

// ---- Memory: blocks with their size in front, 8-byte aligned ----

const HDR: usize = 8;

fn layout(n: usize) -> core::alloc::Layout {
    core::alloc::Layout::from_size_align(n + HDR, 8).unwrap()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(n: usize) -> *mut u8 {
    let p = unsafe { alloc::alloc::alloc(layout(n)) };
    if p.is_null() {
        return p;
    }
    unsafe {
        (p as *mut usize).write(n);
        p.add(HDR)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut u8) {
    if !p.is_null() {
        unsafe {
            let b = p.sub(HDR);
            alloc::alloc::dealloc(b, layout((b as *const usize).read()));
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut u8, n: usize) -> *mut u8 {
    if p.is_null() {
        return unsafe { malloc(n) };
    }
    unsafe {
        let b = p.sub(HDR);
        let old = (b as *const usize).read();
        let q = alloc::alloc::realloc(b, layout(old), n + HDR);
        if q.is_null() {
            return q;
        }
        (q as *mut usize).write(n);
        q.add(HDR)
    }
}

/// REGTRACE=2: every statement run, with its arguments, to standard output.
fn every_statement() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering};
    static ON: AtomicU8 = AtomicU8::new(0);
    match ON.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let mut v: *const u8 = core::ptr::null();
            let on = unsafe { os2::DosScanEnv(b"REGTRACE\0".as_ptr(), &mut v) } == 0 && !v.is_null() && unsafe { *v } == b'2';
            ON.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
    }
}

/// REGTRACE=1: SQLite's errors to standard output.
pub fn trace(what: &[u8], db: *mut c_void, rc: i32) {
    let mut v: *const u8 = core::ptr::null();
    if unsafe { os2::DosScanEnv(b"REGTRACE\0".as_ptr(), &mut v) } != 0 {
        return;
    }
    let mut line = b"REGISTRY: ".to_vec();
    line.extend_from_slice(what);
    line.extend_from_slice(b" rc=");
    let mut n = alloc::vec::Vec::new();
    let mut r = rc as u32;
    loop {
        n.push(b'0' + (r % 10) as u8);
        r /= 10;
        if r == 0 { break; }
    }
    n.reverse();
    line.extend(n);
    if !db.is_null() {
        line.extend_from_slice(b" ");
        let m = unsafe { sqlite3_errmsg(db) };
        let mut i = 0;
        while unsafe { *m.add(i) } != 0 {
            line.push(unsafe { *m.add(i) });
            i += 1;
        }
    }
    line.extend_from_slice(b"\r\n");
    let mut w = 0;
    unsafe { os2::DosWrite(1, line.as_ptr(), line.len() as u32, &mut w) };
}

// ---- A connection ----

/// A bound parameter.
pub enum Arg<'a> {
    B(&'a [u8]),
    I(i64),
}

/// A result column.
pub struct Row(*mut c_void);

impl Row {
    pub fn int(&self, i: i32) -> i64 {
        unsafe { sqlite3_column_int64(self.0, i) }
    }
    pub fn blob(&self, i: i32) -> Vec<u8> {
        unsafe {
            let p = sqlite3_column_blob(self.0, i);
            let n = sqlite3_column_bytes(self.0, i) as usize;
            if p.is_null() { Vec::new() } else { core::slice::from_raw_parts(p, n).to_vec() }
        }
    }
}

pub struct Db {
    db: *mut c_void,
    /// Prepared statements by their text's address (the texts are
    /// constants).
    stmts: Vec<(usize, *mut c_void)>,
}

impl Db {
    /// Open (make) the database `name` (NUL-terminated).
    pub fn open(name: &[u8]) -> Option<Db> {
        let mut db = core::ptr::null_mut();
        let r = unsafe { sqlite3_open_v2(name.as_ptr(), &mut db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, core::ptr::null()) };
        if r != SQLITE_OK || db.is_null() {
            trace(b"open", db, r);
            return None;
        }
        unsafe { sqlite3_busy_timeout(db, 20000) };
        Some(Db { db, stmts: Vec::new() })
    }

    /// Run statements (NUL-terminated, no results).
    pub fn exec(&self, sql: &[u8]) -> bool {
        let r = unsafe { sqlite3_exec(self.db, sql.as_ptr(), 0, 0, 0) };
        if r != SQLITE_OK {
            trace(&sql[..sql.len().min(40)], self.db, r);
        }
        r == SQLITE_OK
    }

    fn stmt(&mut self, sql: &'static [u8]) -> Option<*mut c_void> {
        let key = sql.as_ptr() as usize;
        if let Some(&(_, s)) = self.stmts.iter().find(|s| s.0 == key) {
            return Some(s);
        }
        let mut s = core::ptr::null_mut();
        let r = unsafe { sqlite3_prepare_v2(self.db, sql.as_ptr(), sql.len() as i32, &mut s, 0) };
        if r != SQLITE_OK || s.is_null() {
            trace(&sql[..sql.len().min(40)], self.db, r);
            return None;
        }
        self.stmts.push((key, s));
        Some(s)
    }

    /// Run a statement, calling `f` with each row; false when it failed.
    pub fn query(&mut self, sql: &'static [u8], args: &[Arg], mut f: impl FnMut(&Row)) -> bool {
        if every_statement() {
            let mut line = b"REGISTRY: ".to_vec();
            line.extend_from_slice(&sql[..sql.len().min(48)]);
            for a in args {
                line.extend_from_slice(b" | ");
                match a {
                    Arg::B(b) => line.extend(b.iter().take(80).map(|&c| if (0x20..0x7f).contains(&c) { c } else { b'.' })),
                    Arg::I(v) => line.extend_from_slice(alloc::format!("{v}").as_bytes()),
                }
            }
            line.extend_from_slice(b"\r\n");
            let mut w = 0;
            unsafe { os2::DosWrite(1, line.as_ptr(), line.len() as u32, &mut w) };
        }
        let Some(s) = self.stmt(sql) else { return false };
        for (i, a) in args.iter().enumerate() {
            let i = i as i32 + 1;
            unsafe {
                match a {
                    // A zero-length blob is bound as one, not as NULL.
                    Arg::B(b) => sqlite3_bind_blob(s, i, if b.is_empty() { b"".as_ptr() } else { b.as_ptr() }, b.len() as i32, TRANSIENT),
                    Arg::I(v) => sqlite3_bind_int64(s, i, *v),
                };
            }
        }
        let ok = loop {
            match unsafe { sqlite3_step(s) } {
                SQLITE_ROW => f(&Row(s)),
                SQLITE_DONE => break true,
                r => {
                    trace(&sql[..sql.len().min(40)], self.db, r);
                    break false;
                }
            }
        };
        unsafe {
            sqlite3_reset(s);
            sqlite3_clear_bindings(s);
        }
        ok
    }

    /// Run a statement for its effect.
    pub fn run(&mut self, sql: &'static [u8], args: &[Arg]) -> bool {
        self.query(sql, args, |_| {})
    }

    /// The first row's first column as a number.
    pub fn int(&mut self, sql: &'static [u8], args: &[Arg]) -> Option<i64> {
        let mut v = None;
        self.query(sql, args, |r| {
            if v.is_none() {
                v = Some(r.int(0));
            }
        });
        v
    }

    pub fn changes(&self) -> i32 {
        unsafe { sqlite3_changes(self.db) }
    }

    pub fn in_transaction(&self) -> bool {
        unsafe { sqlite3_get_autocommit(self.db) == 0 }
    }
}
