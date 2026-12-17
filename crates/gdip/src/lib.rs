//! What W32GDIP.DLL (rs2's GDI+, docs/WIN32.md) draws with, with no OS
//! dependencies (host-tested):
//!
//! - [`geom`]: matrices and paths: their figures, curves, flattening;
//! - [`stroke`]: the outline of a line of some width, dashes, caps, joins;
//! - [`raster`]: what pixels a shape covers, and how much of each;
//! - [`region`]: areas combined from shapes;
//! - [`paint`]: what colour a brush or a picture has at a pixel;
//! - [`blend`]: colours onto rows of pixels.
//!
//! Colours are 0xAARRGGBB; between `paint` and `blend` they are
//! premultiplied.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod blend;
pub mod geom;
pub mod paint;
pub mod raster;
pub mod region;
pub mod stroke;

#[cfg(test)]
mod tests;

pub(crate) fn floor(x: f64) -> f64 {
    libm::floor(x)
}
pub(crate) fn ceil(x: f64) -> f64 {
    libm::ceil(x)
}
pub(crate) fn sqrt(x: f64) -> f64 {
    libm::sqrt(x)
}
