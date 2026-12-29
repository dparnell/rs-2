//! W32ODBCP.DLL: ODBCCP32.DLL of rs2's Win32 layer (docs/WIN32.md,
//! "ODBC"): the installer's calls: drivers (ODBCINST.INI) and data
//! sources (ODBC.INI), both in the registry under Software\ODBC, the
//! user's and the computer's; and the dialogs for picking and managing
//! data sources.
//!
//! - util.rs: strings, the registry (W32ODBC has it too);
//! - profile.rs: the INI files' calls, data sources, file data sources;
//! - install.rs: drivers and translators, their setup DLLs;
//! - dialogs.rs: the dialogs.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;
extern crate os2;

mod dialogs;
mod install;
mod profile;
#[cfg(target_arch = "x86")]
mod thunks;
pub mod util;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use util::*;

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

pub const GENERAL_ERR: u32 = 1;
pub const INVALID_BUFF_LEN: u32 = 2;
pub const INVALID_REQUEST_TYPE: u32 = 5;
pub const COMPONENT_NOT_FOUND: u32 = 6;
pub const INVALID_NAME: u32 = 7;
pub const INVALID_KEYWORD_VALUE: u32 = 8;
pub const INVALID_DSN: u32 = 9;
pub const REQUEST_FAILED: u32 = 11;
pub const INVALID_PATH: u32 = 12;
pub const LOAD_LIB_FAILED: u32 = 13;
pub const INVALID_PARAM_SEQUENCE: u32 = 14;
pub const USER_CANCELED: u32 = 16;
pub const WRITING_SYSINFO_FAILED: u32 = 19;
pub const REMOVE_DSN_FAILED: u32 = 20;
pub const OUTPUT_STRING_TRUNCATED: u32 = 22;

static ERRORS: Global<Vec<(u32, W)>> = Global::new(Vec::new());
/// SQLSetConfigMode's.
static MODE: AtomicU32 = AtomicU32::new(BOTH);

pub fn mode() -> u32 {
    MODE.load(Relaxed)
}

pub fn set_mode(m: u32) {
    MODE.store(m, Relaxed);
}

/// The start of a call: the last one's errors go.
pub fn begin(what: &str) {
    if tracing() {
        log(format_args!("odbccp32: {what}"));
    }
    ERRORS.with(|e| e.clear());
}

/// Record an error; FALSE.
pub fn fail(code: u32) -> i32 {
    let t = match code {
        INVALID_BUFF_LEN => "Invalid buffer length",
        INVALID_REQUEST_TYPE => "Invalid type of request",
        COMPONENT_NOT_FOUND => "Component not found in the registry",
        INVALID_NAME => "Invalid driver or translator name",
        INVALID_KEYWORD_VALUE => "Invalid keyword-value pairs",
        INVALID_DSN => "Invalid DSN",
        REQUEST_FAILED => "Request failed",
        INVALID_PATH => "Invalid install path",
        LOAD_LIB_FAILED => "Could not load the driver or translator setup library",
        INVALID_PARAM_SEQUENCE => "Invalid parameter sequence",
        USER_CANCELED => "User canceled operation",
        WRITING_SYSINFO_FAILED => "Writing to the registry failed",
        REMOVE_DSN_FAILED => "Removing the data source failed",
        OUTPUT_STRING_TRUNCATED => "Output string truncated due to a buffer length limitation",
        _ => "General installer error",
    };
    post(code, w(t));
    0
}

pub fn post(code: u32, text: W) {
    if tracing() {
        log(format_args!("odbccp32: error {code}: {}", show(&text)));
    }
    ERRORS.with(|e| if e.len() < 8 { e.push((code, text)) });
}

/// An entry (a word's place may be odd).
pub fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

const SQL_NO_DATA: i32 = 100;

fn error(i: u16) -> Option<(u32, W)> {
    ERRORS.with(|e| e.get((i as usize).wrapping_sub(1)).cloned())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallerError(i: u16, code: *mut u32, msg: *mut u8, cap: u16, len: *mut u16) -> i32 {
    if i == 0 || i > 8 {
        return -1;
    }
    let Some((c, t)) = error(i) else { return SQL_NO_DATA };
    let t = w2a(&t);
    put(code, c);
    put(len, t.len() as u16);
    (!msg.is_null() && !put_a(&t, msg, cap as usize)) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallerErrorW(i: u16, code: *mut u32, msg: *mut u16, cap: u16, len: *mut u16) -> i32 {
    if i == 0 || i > 8 {
        return -1;
    }
    let Some((c, t)) = error(i) else { return SQL_NO_DATA };
    put(code, c);
    put(len, t.len() as u16);
    (!msg.is_null() && !put_w(&t, msg, cap as usize)) as i32
}

fn post_error(code: u32, t: Option<W>) -> i32 {
    if !(1..=22).contains(&code) {
        return -1;
    }
    match t {
        Some(t) if !t.is_empty() => post(code, t),
        _ => {
            fail(code);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLPostInstallerError(code: u32, msg: *const u8) -> i32 {
    post_error(code, from_a(msg))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLPostInstallerErrorW(code: u32, msg: *const u16) -> i32 {
    post_error(code, from_w(msg))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetConfigMode(m: *mut u16) -> i32 {
    begin("SQLGetConfigMode");
    put(m, mode() as u16);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLSetConfigMode(m: u16) -> i32 {
    begin("SQLSetConfigMode");
    if m > 2 {
        return fail(INVALID_PARAM_SEQUENCE);
    }
    set_mode(m as u32);
    1
}

// ---- A list: strings each with a NUL, and one NUL more ----

/// The strings of a list at `p`.
pub fn list_w(p: *const u16) -> Vec<W> {
    let mut out = Vec::new();
    let mut p = p;
    while let Some(s) = from_w(p).filter(|s| !s.is_empty()) {
        p = unsafe { p.add(s.len() + 1) };
        out.push(s);
    }
    out
}

pub fn list_a(p: *const u8) -> Vec<W> {
    let mut out = Vec::new();
    let mut p = p;
    while !bytes(p).is_empty() {
        let b = bytes(p);
        p = unsafe { p.add(b.len() + 1) };
        out.push(a2w(b));
    }
    out
}

/// The strings as a list, without the last NUL (put_w and put_a add it).
pub fn join(l: &[W]) -> W {
    l.iter().flat_map(|s| z(s)).collect()
}

/// The strings whole, as many as fit in `cap`, as one list.
pub fn fit(l: &[W], cap: usize, size: impl Fn(&[u16]) -> usize) -> (W, bool) {
    let mut out = Vec::new();
    let mut n = 1;
    for s in l {
        n += size(s) + 1;
        if n > cap {
            return (out, false);
        }
        out.extend(z(s));
    }
    (out, true)
}
