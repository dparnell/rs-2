//! Webcams (docs/CAMERA.md), with no OS dependencies (host-tested):
//!
//! - [`uvc`]: the USB Video Class as `USBCAM.KMD` needs it: what a camera's
//!   descriptors offer, the negotiation of a format, pictures put together
//!   from the payloads;
//! - [`device`]: the interface of `\DEV\CAMERA$`, which the driver serves
//!   and programs use;
//! - [`pixels`]: a picture as it came turned into RGB.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod device;
#[cfg(feature = "pixels")]
pub mod pixels;
pub mod uvc;

/// A pixel format's four characters in one number, as Windows and OS/2's
/// multimedia write them.
pub const fn fourcc(c: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*c)
}

/// Motion JPEG: each picture a JPEG file, often without Huffman tables.
pub const MJPG: u32 = fourcc(b"MJPG");
/// 4:2:2, packed: Y0 U Y1 V.
pub const YUY2: u32 = fourcc(b"YUY2");
/// 4:2:2, packed: U Y0 V Y1.
pub const UYVY: u32 = fourcc(b"UYVY");
/// 4:2:0: the Y plane, then U and V in turns.
pub const NV12: u32 = fourcc(b"NV12");
/// 4:2:0: the Y, U and V planes.
pub const I420: u32 = fourcc(b"I420");
/// Grey, 8 bits (infrared cameras).
pub const GREY: u32 = fourcc(b"GREY");

/// The bytes of a picture; 0 for a compressed or unknown format.
pub fn picture_size(format: u32, width: u32, height: u32) -> usize {
    let n = width as usize * height as usize;
    match format {
        YUY2 | UYVY => n * 2,
        NV12 | I420 => n * 3 / 2,
        GREY => n,
        _ => 0,
    }
}
