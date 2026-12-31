//! What W32WIC.DLL (rs2's Windows Imaging Component, docs/WIN32.md) does
//! with pictures, with no OS dependencies (host-tested):
//!
//! - [`format`]: pixel formats and conversion between them;
//! - [`codec`]: files in: PNG, BMP, ICO, GIF (every frame), JPEG, TIFF;
//! - [`encode`]: files out: PNG, BMP, GIF, JPEG, TIFF;
//! - [`ops`]: scaling, turning, fixed and made palettes.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod codec;
pub mod encode;
pub mod format;
pub mod ops;
pub mod png;

#[cfg(test)]
mod tests;

use alloc::vec::Vec;
use format::Pf;

/// A picture: rows top-down, `stride` bytes each.
#[derive(Clone, Debug)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub pf: Pf,
    pub stride: usize,
    pub data: Vec<u8>,
    /// The colours (ARGB) of an indexed format.
    pub pal: Vec<u32>,
    pub dpi: (f64, f64),
}

impl Frame {
    /// An empty picture; none when it is too large to have.
    pub fn new(w: u32, h: u32, pf: Pf) -> Option<Frame> {
        let stride = pf.stride(w);
        let n = stride.checked_mul(h as usize).filter(|&n| n <= 0x4000_0000)?;
        let mut data = Vec::new();
        data.try_reserve_exact(n).ok()?;
        data.resize(n, 0);
        Some(Frame { w, h, pf, stride, data, pal: Vec::new(), dpi: (96.0, 96.0) })
    }

    pub fn row(&self, y: u32) -> &[u8] {
        let at = y as usize * self.stride;
        &self.data[at..at + self.stride]
    }

    pub fn row_mut(&mut self, y: u32) -> &mut [u8] {
        let at = y as usize * self.stride;
        &mut self.data[at..at + self.stride]
    }

    /// The picture in another format.
    pub fn to(&self, pf: Pf, pal: &[u32]) -> Option<Frame> {
        let mut o = Frame::new(self.w, self.h, pf)?;
        o.dpi = self.dpi;
        o.pal = pal.to_vec();
        for y in 0..self.h {
            format::convert_row(self.row(y), self.pf, &self.pal, o.row_mut(y), pf, pal, self.w as usize);
        }
        Some(o)
    }
}
