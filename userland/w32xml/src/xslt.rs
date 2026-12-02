//! transformNode: not yet.

use alloc::string::String;

use crate::dom::Doc;

pub fn transform(_d: *mut Doc, _n: usize, _sd: *mut Doc, _si: usize) -> Result<String, &'static str> {
    Err("XSLT is not supported")
}
