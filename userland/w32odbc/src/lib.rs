//! W32ODBC.DLL: ODBC32.DLL of rs2's Win32 layer, the ODBC driver manager
//! (docs/WIN32.md, "ODBC"). Programs call it; it finds the data source's
//! driver in the registry, loads its DLL and passes the calls on, with
//! the driver's handles in place of its own, the strings in the
//! driver's character set (a driver with SQLConnectW takes UTF-16, any
//! other the code page's bytes) and the calls of the ODBC version the
//! driver has (2 or 3).
//!
//! - handles.rs: environments, connections, statements, descriptors;
//! - diag.rs: the diagnostic records, the driver manager's own and the
//!   driver's;
//! - driver.rs: a driver's DLL, its functions and calls of them;
//! - conv.rs: string arguments between program and driver;
//! - connect.rs: data sources, connecting, connections' attributes;
//! - stmt.rs: statements; desc.rs: descriptors;
//! - util.rs (W32ODBCP's): strings and the registry.
//!
//! Every function with strings is here once for both character sets
//! (`e`: the caller's), with its exports: NAME (NAMEA is the same one,
//! exports.extra) and NAMEW.
//!
//! Not here: connection pooling (its attributes are kept), the cursor
//! library (SQL_CUR_USE_ODBC is accepted; the driver's cursors are
//! used), ODBC's own tracing (SET W32ODBC=1 logs the calls), SQL_C_WCHAR
//! data for ANSI drivers (theirs to convert).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;
extern crate os2;

mod connect;
mod conv;
mod desc;
mod diag;
mod driver;
mod handles;
mod stmt;
#[cfg(target_arch = "x86")]
mod thunks;
#[path = "../../w32odbcp/src/util.rs"]
pub mod util;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

// The handles, addresses, SQLLENs and SQLULENs (`usize`, `isize`) are 64
// bits wide in Win64, and so are statements' attributes (docs/WIN64.md).

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// SQLRETURN (a SHORT; returned in all of EAX).
pub type Ret = i32;

pub const SUCCESS: Ret = 0;
pub const INFO: Ret = 1;
pub const STILL_EXECUTING: Ret = 2;
pub const NEED_DATA: Ret = 99;
pub const NO_DATA: Ret = 100;
pub const ERROR: Ret = -1;
pub const INVALID_HANDLE: Ret = -2;

/// SQL_NULL_TERMINATED.
pub const NTS: i32 = -3;

pub const H_ENV: usize = 1;
pub const H_DBC: usize = 2;
pub const H_STMT: usize = 3;
pub const H_DESC: usize = 4;

pub fn ok(r: Ret) -> bool {
    r == SUCCESS || r == INFO
}

/// Write an output argument, if wanted.
pub fn put<T>(p: usize, v: T) {
    if p != 0 {
        unsafe { (p as *mut T).write_unaligned(v) };
    }
}

pub fn peek<T: Copy>(p: usize) -> T {
    unsafe { (p as *const T).read_unaligned() }
}
