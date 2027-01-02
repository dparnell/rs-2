//! A picture on a window.

use crate::pix;
use crate::sys::*;

const SRCCOPY: u32 = 0x00cc_0020;
const BLACKNESS: u32 = 0x42;

/// Draw the part `src` (left, top, width, height) of a picture in the
/// rectangle `dst` of a device context.
pub fn draw(hdc: u32, (f, w, h): (u32, u32, u32), data: &[u8], src: [i32; 4], dst: [i32; 4]) {
    let mut bmi = [0u32; 13];
    bmi[..10].copy_from_slice(&pix::header(f, w, h));
    bmi[10..].copy_from_slice(&[0xf800, 0x07e0, 0x001f]);
    if data.len() < pix::size(f, w, h) || dst[2] <= 0 || dst[3] <= 0 {
        return;
    }
    // (StretchDIBits counts from a picture's bottom row.)
    let from = h as i32 - src[1] - src[3];
    unsafe {
        SetStretchBltMode(hdc, 3);
        StretchDIBits(hdc, dst[0], dst[1], dst[2], dst[3], src[0], from, src[2], src[3], data.as_ptr(), bmi.as_ptr() as *const u8, 0, SRCCOPY);
    }
}

/// Black in `all`, but not in `but`.
pub fn black_around(hdc: u32, all: [i32; 2], but: [i32; 4]) {
    let (l, t, r, b) = (but[0].clamp(0, all[0]), but[1].clamp(0, all[1]), (but[0] + but[2]).clamp(0, all[0]), (but[1] + but[3]).clamp(0, all[1]));
    for [x, y, w, h] in [[0, 0, all[0], t], [0, b, all[0], all[1] - b], [0, t, l, b - t], [r, t, all[0] - r, b - t]] {
        if w > 0 && h > 0 {
            unsafe { PatBlt(hdc, x, y, w, h, BLACKNESS) };
        }
    }
}

pub fn client(h: u32) -> [i32; 2] {
    let mut r = [0; 4];
    unsafe { GetClientRect(h, &mut r) };
    [r[2], r[3]]
}
