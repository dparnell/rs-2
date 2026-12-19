//! Text of OS/2's functions is in the process's code page: 437 or 850
//! (userland-std/webcore has the tables).

#[path = "../../../webcore/src/codepage.rs"]
#[allow(dead_code)]
mod tables;

pub use tables::{current, decode, encode};

/// A file's name as the C library takes it: bytes in the code page.
pub fn path(name: &str) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(encode(name, current())).into()
}

/// The same the other way.
pub fn name(s: &std::ffi::OsStr) -> String {
    use std::os::unix::ffi::OsStrExt;
    decode(s.as_bytes(), current())
}
