//! Where the keys and values are kept: an SQLite database,
//! \OS2\SYSTEM\REGISTRY.DB on the boot drive, shared by every process
//! (SQLite's locking, sqlite/rs2.c). Each call is a transaction of its
//! own, committed when it returns, or part of one with those before and
//! after it (lazy.rs); another process sees it at once either way. A key that exists already and a
//! value set to what it holds need no write transaction (Delphi 7's IDE
//! opens and sets thousands on its first start).
//!
//! keys: id, path (upper case, from the root: "HKLM\SOFTWARE"; unique),
//!       parent's id (none for the roots HKLM, HKU and DYN), name as given.
//! vals: id (the order values were made in), key's id, name in upper case
//!       (unique for the key), name as given, type, data.
//!
//! The first process to open a new database copies the keys of the
//! profiles rs2 kept them in before (REGSYS.INI, REGUSER.INI).
//!
//! Threads of a process share the connection: a mutex semaphore keeps
//! them apart (SQLite is built without its own).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::sqlite::{Arg, Db};

static mut DB: Option<Db> = None;
static mut TRIED: bool = false;
static SEM: AtomicU32 = AtomicU32::new(0);

/// A value: (name as given, type, data).
pub type Value = (Vec<u8>, u32, Vec<u8>);

fn sem() -> u32 {
    let s = SEM.load(Ordering::Acquire);
    if s != 0 {
        return s;
    }
    let mut h = 0;
    unsafe { os2::DosCreateMutexSem(core::ptr::null(), &mut h, 0, 0) };
    match SEM.compare_exchange(0, h, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => h,
        Err(other) => {
            unsafe { os2::DosCloseMutexSem(h) };
            other
        }
    }
}

/// Run `f` with the database, opened on first use; None when it cannot
/// be opened.
fn with<R>(f: impl FnOnce(&mut Db) -> R) -> Option<R> {
    let s = sem();
    unsafe { os2::DosRequestMutexSem(s, u32::MAX) };
    crate::lazy::settle();
    let db = unsafe { &mut *core::ptr::addr_of_mut!(DB) };
    let tried = unsafe { &mut *core::ptr::addr_of_mut!(TRIED) };
    if db.is_none() && !*tried {
        *tried = true;
        *db = crate::stack::deep(open);
    }
    let r = crate::stack::deep(|| db.as_mut().map(f));
    unsafe { os2::DosReleaseMutexSem(s) };
    r
}

pub fn boot_drive() -> u8 {
    let mut drive = 3u32;
    // QSV_BOOT_DRIVE.
    unsafe { os2::DosQuerySysInfo(5, 5, &mut drive, 4) };
    b'@' + drive as u8
}

const PRAGMAS: &[u8] = b"PRAGMA journal_mode=TRUNCATE; PRAGMA synchronous=NORMAL;\0";

const SCHEMA: &[u8] = b"CREATE TABLE IF NOT EXISTS keys(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, parent INTEGER, name BLOB NOT NULL);\
CREATE INDEX IF NOT EXISTS keys_parent ON keys(parent, path);\
CREATE TABLE IF NOT EXISTS vals(id INTEGER PRIMARY KEY, key INTEGER NOT NULL, uname BLOB NOT NULL, name BLOB NOT NULL, type INTEGER NOT NULL, data BLOB NOT NULL, UNIQUE(key, uname));\
INSERT OR IGNORE INTO keys(path, parent, name) VALUES(CAST('HKLM' AS BLOB), NULL, CAST('HKLM' AS BLOB)), (CAST('HKU' AS BLOB), NULL, CAST('HKU' AS BLOB)), (CAST('DYN' AS BLOB), NULL, CAST('DYN' AS BLOB));\0";

/// %RS2REGISTRY% if set (a test disk's own registry, when the boot drive
/// is made anew each time), else the boot drive's.
fn path() -> alloc::vec::Vec<u8> {
    let mut p: *const u8 = core::ptr::null();
    if unsafe { os2::DosScanEnv(c"RS2REGISTRY".as_ptr() as _, &mut p) } == 0 && !p.is_null() {
        let v = unsafe { core::ffi::CStr::from_ptr(p as _) };
        if !v.is_empty() {
            return v.to_bytes_with_nul().to_vec();
        }
    }
    let mut name = alloc::vec![boot_drive()];
    name.extend_from_slice(b":\\OS2\\SYSTEM\\REGISTRY.DB\0");
    name
}

fn open() -> Option<Db> {
    let mut db = Db::open(&path())?;
    if !db.exec(PRAGMAS) || !db.exec(b"BEGIN IMMEDIATE\0") {
        return None;
    }
    if !db.exec(SCHEMA) {
        db.exec(b"ROLLBACK\0");
        return None;
    }
    if db.int(b"PRAGMA user_version", &[]) == Some(0) {
        import(&mut db);
        db.exec(b"PRAGMA user_version=1\0");
    }
    db.exec(b"COMMIT\0");
    Some(db)
}

/// The keys of rs2's profiles from before: an application per key named
/// by its path, the name as given in "K", values in "V" + the name.
fn import(db: &mut Db) {
    for (file, root) in [(&b"REGSYS.INI"[..], &b"HKLM"[..]), (b"REGUSER.INI", b"HKU")] {
        let mut name = alloc::vec![boot_drive()];
        name.extend_from_slice(b":\\OS2\\SYSTEM\\");
        name.extend_from_slice(file);
        name.push(0);
        let hini = unsafe { crate::PrfOpenProfile(0, name.as_ptr()) };
        if hini == 0 {
            continue;
        }
        let mut apps = crate::names(hini, core::ptr::null());
        apps.sort();
        for app in apps {
            // Only the keys of this file's roots (the system file holds
            // DYN's too).
            if !(app.starts_with(root) || app.starts_with(b"DYN")) {
                continue;
            }
            let given = crate::get(hini, &app, b"K");
            let Some(id) = make(db, &app, given.as_deref()) else { continue };
            let a = crate::z(&app);
            for k in crate::names(hini, a.as_ptr()) {
                if k.first() != Some(&b'V') {
                    continue;
                }
                if let Some((n, t, d)) = crate::get(hini, &app, &k).and_then(|raw| crate::decode(&raw)) {
                    put_value(db, id, &k[1..], &n, t, &d);
                }
            }
        }
        unsafe { crate::PrfCloseProfile(hini) };
    }
}

fn id_of(db: &mut Db, path: &[u8]) -> Option<i64> {
    db.int(b"SELECT id FROM keys WHERE path=?1", &[Arg::B(path)])
}

/// Make the key `path` and those above it; the last one named `last`
/// (the others by their upper case names unless they exist). Its id.
fn make(db: &mut Db, path: &[u8], last: Option<&[u8]>) -> Option<i64> {
    if let Some(id) = id_of(db, path) {
        return Some(id);
    }
    let parts: Vec<&[u8]> = path.split(|&c| c == b'\\').collect();
    let mut parent: Option<i64> = None;
    let mut p = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            p.push(b'\\');
        }
        p.extend_from_slice(part);
        if let Some(id) = id_of(db, &p) {
            parent = Some(id);
            continue;
        }
        let name = if i + 1 == parts.len() { last.unwrap_or(part) } else { part };
        let par = match parent {
            Some(x) => Arg::I(x),
            // A root key (made with the database).
            None => return None,
        };
        if !db.run(b"INSERT INTO keys(path, parent, name) VALUES(?1, ?2, ?3)", &[Arg::B(&p), par, Arg::B(name)]) {
            return None;
        }
        parent = Some(id_of(db, &p)?);
    }
    parent
}

fn same_value(db: &mut Db, key: i64, uname: &[u8], name: &[u8], ty: u32, data: &[u8]) -> bool {
    let mut same = false;
    db.query(b"SELECT name, type, data FROM vals WHERE key=?1 AND uname=?2", &[Arg::I(key), Arg::B(uname)], |r| {
        same = r.blob(0) == name && r.int(1) as u32 == ty && r.blob(2) == data;
    });
    same
}

fn put_value(db: &mut Db, key: i64, uname: &[u8], name: &[u8], ty: u32, data: &[u8]) -> bool {
    db.run(
        b"INSERT INTO vals(key, uname, name, type, data) VALUES(?1, ?2, ?3, ?4, ?5) ON CONFLICT(key, uname) DO UPDATE SET name=excluded.name, type=excluded.type, data=excluded.data",
        &[Arg::I(key), Arg::B(uname), Arg::B(name), Arg::I(ty as i64), Arg::B(data)],
    )
}

/// Run `f` in a write transaction: committed when it returns true. In a
/// batch's transaction it is part of that.
fn write(db: &mut Db, f: impl FnOnce(&mut Db) -> bool) -> bool {
    if db.in_transaction() {
        crate::lazy::wrote();
        return f(db);
    }
    if !db.exec(b"BEGIN IMMEDIATE\0") {
        return false;
    }
    if f(db) {
        crate::lazy::leave() || db.exec(b"COMMIT\0")
    } else {
        db.exec(b"ROLLBACK\0");
        false
    }
}

/// Commit the transaction left open (lazy.rs), if there is one.
pub fn flush(wait: u32) {
    let s = sem();
    if unsafe { os2::DosRequestMutexSem(s, wait) } != 0 {
        return;
    }
    if let Some(db) = unsafe { &mut *core::ptr::addr_of_mut!(DB) } {
        commit_open(db);
    }
    unsafe { os2::DosReleaseMutexSem(s) };
}

fn commit_open(db: &mut Db) {
    if crate::lazy::open() {
        crate::stack::deep(|| db.exec(b"COMMIT\0"));
        crate::lazy::closed();
    }
}

/// Run `f` (store calls) as one transaction: one commit for all it
/// writes.
pub fn batch(f: impl FnOnce()) {
    // (Part of the program's own batch if one is going on.)
    let own = with(|db| !db.in_transaction() && db.exec(b"BEGIN IMMEDIATE\0")).unwrap_or(false);
    f();
    if own {
        with(|db| crate::lazy::leave() || db.exec(b"COMMIT\0"));
    }
}

/// End the transaction going on, if any, and begin another if `on`.
pub fn transaction(on: bool) {
    with(|db| {
        commit_open(db);
        if db.in_transaction() {
            db.exec(b"COMMIT\0");
        }
        if on {
            db.exec(b"BEGIN IMMEDIATE\0");
        }
    });
}

/// Whether the database can be used.
pub fn ready() -> bool {
    with(|_| ()).is_some()
}

/// Whether the keys every registry starts with still have to be made
/// (user_version 1: made or copied, not seeded); `done` marks them made.
pub fn needs_seed() -> bool {
    with(|db| db.int(b"PRAGMA user_version", &[]) == Some(1)).unwrap_or(false)
}

pub fn seeded() {
    with(|db| db.exec(b"PRAGMA user_version=2\0"));
}

pub fn exists(path: &[u8]) -> bool {
    with(|db| id_of(db, path).is_some()).unwrap_or(false)
}

/// A key's name as given.
pub fn name(path: &[u8]) -> Option<Vec<u8>> {
    with(|db| {
        let mut v = None;
        db.query(b"SELECT name FROM keys WHERE path=?1", &[Arg::B(path)], |r| v = Some(r.blob(0)));
        v
    })
    .flatten()
}

/// Make the key `base` + `sub` and the keys above it; names as given in
/// `sub`.
pub fn create(base: &[u8], sub: &[u8]) -> bool {
    with(|db| {
        // A key that exists already (most RegCreateKeyEx calls: Delphi's
        // TRegistry opens keys so) needs no write transaction.
        let mut full = base.to_vec();
        for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
            full.push(b'\\');
            full.extend(crate::upper(part));
        }
        if id_of(db, &full).is_some() {
            return true;
        }
        let mut path = base.to_vec();
        let mut ok = true;
        write(db, |db| {
            if make(db, base, None).is_none() {
                return false;
            }
            for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
                path.push(b'\\');
                path.extend(crate::upper(part));
                if make(db, &path, Some(part)).is_none() {
                    ok = false;
                    return false;
                }
            }
            true
        }) && ok
    })
    .unwrap_or(false)
}

/// A key's subkeys: (path, name as given), by path.
pub fn children(path: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    with(|db| {
        let mut v = Vec::new();
        db.query(b"SELECT path, name FROM keys WHERE parent=(SELECT id FROM keys WHERE path=?1) ORDER BY path", &[Arg::B(path)], |r| {
            v.push((r.blob(0), r.blob(1)))
        });
        v
    })
    .unwrap_or_default()
}

/// The i-th subkey's name as given.
pub fn child(path: &[u8], i: u32) -> Option<Vec<u8>> {
    with(|db| {
        let mut v = None;
        db.query(
            b"SELECT name FROM keys WHERE parent=(SELECT id FROM keys WHERE path=?1) ORDER BY path LIMIT 1 OFFSET ?2",
            &[Arg::B(path), Arg::I(i as i64)],
            |r| v = Some(r.blob(0)),
        );
        v
    })
    .flatten()
}

/// The paths below `path` ("P\..." up to "P]": '\' + 1).
fn below(path: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (mut lo, mut hi) = (path.to_vec(), path.to_vec());
    lo.push(b'\\');
    hi.push(b'\\' + 1);
    (lo, hi)
}

/// Delete the keys below a key and their values; the key itself too
/// when `itself`.
pub fn delete_tree(path: &[u8], itself: bool) -> bool {
    let (lo, hi) = below(path);
    with(|db| {
        write(db, |db| {
            let a = [Arg::B(&lo), Arg::B(&hi)];
            if !db.run(b"DELETE FROM vals WHERE key IN (SELECT id FROM keys WHERE path>=?1 AND path<?2)", &a)
                || !db.run(b"DELETE FROM keys WHERE path>=?1 AND path<?2", &a)
            {
                return false;
            }
            !itself
                || db.run(b"DELETE FROM vals WHERE key=(SELECT id FROM keys WHERE path=?1)", &[Arg::B(path)])
                    && db.run(b"DELETE FROM keys WHERE path=?1", &[Arg::B(path)])
        })
    })
    .unwrap_or(false)
}

/// A key's values, in the order they were made.
pub fn values(path: &[u8]) -> Vec<Value> {
    with(|db| {
        let mut v = Vec::new();
        db.query(b"SELECT v.name, v.type, v.data FROM vals v, keys k WHERE k.path=?1 AND v.key=k.id ORDER BY v.id", &[Arg::B(path)], |r| {
            v.push((r.blob(0), r.int(1) as u32, r.blob(2)))
        });
        v
    })
    .unwrap_or_default()
}

/// The values that make a key map others (map.rs): OS2_INI_FILE_NAME,
/// OS2_INI_APP_NAME, OS2_INI_ACCESS_METHOD.
pub fn map_values(path: &[u8]) -> Vec<Value> {
    with(|db| {
        let mut v = Vec::new();
        db.query(
            b"SELECT v.name, v.type, v.data FROM vals v, keys k WHERE k.path=?1 AND v.key=k.id AND v.uname IN (CAST('OS2_INI_FILE_NAME' AS BLOB), CAST('OS2_INI_APP_NAME' AS BLOB), CAST('OS2_INI_ACCESS_METHOD' AS BLOB)) ORDER BY v.id",
            &[Arg::B(path)],
            |r| v.push((r.blob(0), r.int(1) as u32, r.blob(2))),
        );
        v
    })
    .unwrap_or_default()
}

/// One value, by its name in upper case.
pub fn value(path: &[u8], uname: &[u8]) -> Option<Value> {
    with(|db| {
        let mut v = None;
        db.query(b"SELECT v.name, v.type, v.data FROM vals v, keys k WHERE k.path=?1 AND v.key=k.id AND v.uname=?2", &[Arg::B(path), Arg::B(uname)], |r| {
            v = Some((r.blob(0), r.int(1) as u32, r.blob(2)))
        });
        v
    })
    .flatten()
}

/// Store a value of an existing key (false when the key is gone).
pub fn set_value(path: &[u8], name: &[u8], ty: u32, data: &[u8]) -> bool {
    let uname = crate::upper(name);
    with(|db| match id_of(db, path) {
        // The same value again: nothing to write.
        Some(id) if same_value(db, id, &uname, name, ty, data) => true,
        Some(id) => write(db, |db| put_value(db, id, &uname, name, ty, data)),
        None => false,
    })
    .unwrap_or(false)
}

/// Delete a value; false when there was none.
pub fn delete_value(path: &[u8], uname: &[u8]) -> bool {
    with(|db| {
        let mut gone = false;
        write(db, |db| {
            let ok = db.run(b"DELETE FROM vals WHERE key=(SELECT id FROM keys WHERE path=?1) AND uname=?2", &[Arg::B(path), Arg::B(uname)]);
            gone = ok && db.changes() > 0;
            ok
        }) && gone
    })
    .unwrap_or(false)
}
