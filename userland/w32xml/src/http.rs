//! XMLHTTP: not yet.

use alloc::vec::Vec;

use crate::com::*;

pub fn new() -> u32 {
    crate::new_document()
}

pub unsafe fn free(_p: *mut Hdr) {}

pub fn fetch(_url: &str) -> Option<Vec<u8>> {
    None
}
