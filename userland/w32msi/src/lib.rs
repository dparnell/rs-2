//! W32MSI.DLL: MSI of rs2's Win32 layer (docs/WIN32.md, "Windows
//! Installer"). The database, its SQL and the install engine are
//! crates/msi; this is the API over them (handles, A and W strings,
//! Windows' ordinals), the engine's host over Win32 (host.rs), custom
//! actions and the products installed (install.rs), the UI (ui.rs).
//!
//! - api.rs: databases, views, records, summary information;
//! - install.rs: MsiInstallProduct, sessions, custom actions, products;
//! - stubs.rs: polite stubs for the rest of msi.dll's functions.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod api;
mod dialog;
mod host;
mod install;
mod stubs;
#[cfg(target_arch = "x86")]
mod thunks;
mod ui;
mod win;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use msi::{Database, Record, Session, View};

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// A pointer's size.
pub const PTR: usize = size_of::<usize>();

/// An offset or size in the 32-bit and in the 64-bit form of a structure
/// (docs/WIN64.md).
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

/// A kernel or USER handle as a program gets it: sign-extended.
pub fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

pub static HMOD: AtomicU32 = AtomicU32::new(0);

pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_INVALID_DATA: u32 = 13;
pub const ERROR_OPEN_FAILED: u32 = 110;
pub const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_MORE_DATA: u32 = 234;
pub const ERROR_NO_MORE_ITEMS: u32 = 259;
pub const ERROR_DIRECTORY: u32 = 267;
pub const ERROR_INSTALL_USEREXIT: u32 = 1602;
pub const ERROR_INSTALL_FAILURE: u32 = 1603;
pub const ERROR_UNKNOWN_PRODUCT: u32 = 1605;
pub const ERROR_UNKNOWN_FEATURE: u32 = 1606;
pub const ERROR_UNKNOWN_COMPONENT: u32 = 1607;
pub const ERROR_UNKNOWN_PROPERTY: u32 = 1608;
pub const ERROR_INVALID_HANDLE_STATE: u32 = 1609;
pub const ERROR_BAD_QUERY_SYNTAX: u32 = 1615;
pub const ERROR_INSTALL_PACKAGE_OPEN_FAILED: u32 = 1619;
pub const ERROR_INSTALL_PACKAGE_INVALID: u32 = 1620;
pub const ERROR_FUNCTION_FAILED: u32 = 1627;
pub const ERROR_DATATYPE_MISMATCH: u32 = 1629;
pub const ERROR_INSTALL_PLATFORM_UNSUPPORTED: u32 = 1633;

/// A spin lock's data (yielding while taken). Not re-entrant: never call
/// a program's code while holding it.
pub struct Global<T> {
    lock: core::sync::atomic::AtomicBool,
    v: core::cell::UnsafeCell<T>,
}

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global { lock: core::sync::atomic::AtomicBool::new(false), v: core::cell::UnsafeCell::new(v) }
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.v.get() });
        self.lock.store(false, Ordering::Release);
        r
    }
}

/// A database: one opened with MsiOpenDatabase, or a session's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DbRef {
    Own(u32),
    Session(u32),
}

pub enum Obj {
    Db(DbRef),
    View { db: DbRef, view: View, error: Option<(u32, String)> },
    Record(Record),
    /// A session handle (several handles may name one session).
    Session(u32),
    Summary { db: Option<DbRef>, sum: msi::summary::Summary },
}

pub struct OwnDb {
    pub db: Database,
    pub path: String,
    /// MSIDBOPEN_*: 0 read only, 1 transact, 2 direct, 3 create, 4 create
    /// direct.
    pub mode: u32,
}

/// What MsiSetExternalUI(A/W/Record) set.
#[derive(Clone, Copy, Default)]
pub struct ExtUi {
    pub handler: usize,
    pub filter: u32,
    pub ctx: usize,
    pub wide: bool,
    pub record: bool,
}

pub struct State {
    pub handles: BTreeMap<u32, Obj>,
    pub next: u32,
    pub dbs: BTreeMap<u32, OwnDb>,
    /// Sessions; None while the engine runs one (checked out).
    pub sessions: BTreeMap<u32, Option<Box<Session>>>,
    pub next_db: u32,
    pub ui_level: u32,
    pub ext_ui: ExtUi,
    pub ext_ui_record: ExtUi,
    /// MsiEnableLog: the file and what goes in it.
    pub log: Option<(String, u32, bool)>,
    pub last_error: Option<Record>,
}

pub static STATE: Global<State> = Global::new(State {
    handles: BTreeMap::new(),
    next: 1,
    dbs: BTreeMap::new(),
    sessions: BTreeMap::new(),
    next_db: 1,
    ui_level: 3, // INSTALLUILEVEL_BASIC
    ext_ui: ExtUi { handler: 0, filter: 0, ctx: 0, wide: false, record: false },
    ext_ui_record: ExtUi { handler: 0, filter: 0, ctx: 0, wide: false, record: true },
    log: None,
    last_error: None,
});

impl State {
    pub fn add(&mut self, o: Obj) -> u32 {
        let h = self.next;
        self.next += 1;
        self.handles.insert(h, o);
        h
    }
    /// The database behind a reference (None while its session runs).
    pub fn db(&mut self, r: DbRef) -> Option<&mut Database> {
        match r {
            DbRef::Own(i) => self.dbs.get_mut(&i).map(|d| &mut d.db),
            DbRef::Session(s) => self.sessions.get_mut(&s)?.as_mut().map(|s| &mut s.db),
        }
    }
    pub fn db_of(&self, h: u32) -> Option<DbRef> {
        match self.handles.get(&h)? {
            Obj::Db(r) => Some(*r),
            _ => None,
        }
    }
    pub fn session_of(&self, h: u32) -> Option<u32> {
        match self.handles.get(&h)? {
            Obj::Session(s) => Some(*s),
            _ => None,
        }
    }
    pub fn session(&mut self, h: u32) -> Option<&mut Session> {
        let s = self.session_of(h)?;
        self.sessions.get_mut(&s)?.as_deref_mut()
    }
    pub fn record(&mut self, h: u32) -> Option<&mut Record> {
        match self.handles.get_mut(&h)? {
            Obj::Record(r) => Some(r),
            _ => None,
        }
    }
}

/// A result string to a program's W buffer: the MSI convention (NULL
/// buffer: the length; too small: ERROR_MORE_DATA and the length).
pub unsafe fn out_w(s: &str, buf: *mut u16, pcch: *mut u32) -> u32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    api("  out", format_args!("{:?} cap {}", s, if pcch.is_null() { 0 } else { unsafe { *pcch } }));
    if pcch.is_null() {
        return if buf.is_null() { ERROR_SUCCESS } else { ERROR_INVALID_PARAMETER };
    }
    let cap = unsafe { *pcch } as usize;
    unsafe { *pcch = w.len() as u32 };
    if buf.is_null() {
        return ERROR_SUCCESS;
    }
    if w.len() >= cap {
        if cap > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(w.as_ptr(), buf, cap - 1);
                *buf.add(cap - 1) = 0;
            }
        }
        return ERROR_MORE_DATA;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
        *buf.add(w.len()) = 0;
    }
    ERROR_SUCCESS
}

/// The same for an A buffer (Windows-1252).
pub unsafe fn out_a(s: &str, buf: *mut u8, pcch: *mut u32) -> u32 {
    let a = msi::db::encode(1252, s);
    api("  out", format_args!("{:?} cap {}", s, if pcch.is_null() { 0 } else { unsafe { *pcch } }));
    if pcch.is_null() {
        return if buf.is_null() { ERROR_SUCCESS } else { ERROR_INVALID_PARAMETER };
    }
    let cap = unsafe { *pcch } as usize;
    unsafe { *pcch = a.len() as u32 };
    if buf.is_null() {
        return ERROR_SUCCESS;
    }
    if a.len() >= cap {
        if cap > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(a.as_ptr(), buf, cap - 1);
                *buf.add(cap - 1) = 0;
            }
        }
        return ERROR_MORE_DATA;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(a.as_ptr(), buf, a.len());
        *buf.add(a.len()) = 0;
    }
    ERROR_SUCCESS
}

/// MSITRACE set in the environment: every API call goes to the kernel
/// log (0 unknown, 1 off, 2 on).
static TRACE_API: AtomicU32 = AtomicU32::new(0);

pub fn api(name: &str, args: core::fmt::Arguments) {
    let mut t = TRACE_API.load(Ordering::Relaxed);
    if t == 0 {
        t = if host::env("MSITRACE").is_some() { 2 } else { 1 };
        TRACE_API.store(t, Ordering::Relaxed);
    }
    if t == 2 {
        trace(&alloc::format!("{} {}", name, args));
    }
}

/// A handle to be given: 0 until then, and when the call fails or a view
/// has no more rows (Visual Studio's setup closes what it finds there).
pub fn clear(out: *mut u32) {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
}

/// A line in the kernel log (debugging).
pub fn trace(s: &str) {
    let mut v: Vec<u8> = alloc::format!("w32msi: {}\n", s).into_bytes();
    v.push(0);
    unsafe { win::OutputDebugStringA(v.as_ptr()) };
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(hmod: u32, flag: u32) -> u32 {
    if flag == 0 {
        HMOD.store(hmod, Ordering::Relaxed);
    }
    1
}

/// DllGetVersion: Windows Installer 4.5, as its update for XP.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllGetVersion(info: *mut u32) -> u32 {
    if info.is_null() {
        return 0x8007_0057;
    }
    unsafe {
        if *info < 20 {
            return 0x8007_0057;
        }
        *info.add(1) = 4;
        *info.add(2) = 5;
        *info.add(3) = 6001;
        *info.add(4) = 1; // DLLVER_PLATFORM_WINDOWS
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiCloseHandle(h: u32) -> u32 {
    api("MsiCloseHandle", format_args!("{:x}", h));
    let gone = STATE.with(|st| {
        let o = st.handles.remove(&h);
        // A database's last handle closes it; a session's, the session.
        match &o {
            Some(Obj::Db(DbRef::Own(i))) => {
                let i = *i;
                let used = st.handles.values().any(|x| matches!(x, Obj::Db(DbRef::Own(j)) | Obj::View { db: DbRef::Own(j), .. } | Obj::Summary { db: Some(DbRef::Own(j)), .. } if *j == i));
                if !used {
                    st.dbs.remove(&i);
                }
            }
            Some(Obj::Session(s)) => {
                let s = *s;
                let used = st.handles.values().any(|x| matches!(x, Obj::Session(j) if *j == s));
                if !used && st.sessions.get(&s).is_some_and(|x| x.is_some()) {
                    st.sessions.remove(&s);
                }
            }
            _ => {}
        }
        o.is_some() || h == 0
    });
    if gone { ERROR_SUCCESS } else { ERROR_INVALID_HANDLE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiCloseAllHandles() -> u32 {
    STATE.with(|st| {
        let n = st.handles.len() as u32;
        st.handles.clear();
        st.dbs.clear();
        st.sessions.retain(|_, s| s.is_none());
        n
    })
}
