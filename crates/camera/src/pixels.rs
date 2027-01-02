//! Pictures as cameras send them turned into 24-bit B,G,R.

use alloc::vec::Vec;

use crate::{GREY, I420, MJPG, NV12, UYVY, YUY2};

/// Bytes of a row: padded to 4, as in a bitmap.
pub fn stride(width: u32) -> usize {
    (width as usize * 3).next_multiple_of(4)
}

/// The colour differences of two neighbouring pels, ready to add to a
/// luminance (BT.601, video range: what cameras send).
struct Chroma {
    r: i32,
    g: i32,
    b: i32,
}

impl Chroma {
    fn new(u: u8, v: u8) -> Chroma {
        let (u, v) = (u as i32 - 128, v as i32 - 128);
        Chroma { r: 409 * v + 128, g: -100 * u - 208 * v + 128, b: 516 * u + 128 }
    }

    fn put(&self, y: u8, out: &mut [u8]) {
        let y = (y as i32 - 16) * 298;
        out[0] = ((y + self.b) >> 8).clamp(0, 255) as u8;
        out[1] = ((y + self.g) >> 8).clamp(0, 255) as u8;
        out[2] = ((y + self.r) >> 8).clamp(0, 255) as u8;
    }
}

/// A picture in 24-bit B,G,R, the bottom row first (a bitmap's order), into
/// `out` (its size is set). False if the picture is not what it should be.
pub fn to_bgr(format: u32, width: u32, height: u32, data: &[u8], out: &mut Vec<u8>) -> bool {
    let (w, h, row) = (width as usize, height as usize, stride(width));
    if w == 0 || h == 0 {
        return false;
    }
    if format == MJPG {
        return jpeg(width, height, data, out);
    }
    let size = crate::picture_size(format, width, height);
    if size == 0 || data.len() < size || (format != GREY && w % 2 != 0) {
        return false;
    }
    out.resize(row * h, 0);
    for (y, line) in out.chunks_exact_mut(row).rev().enumerate() {
        let line = &mut line[..w * 3];
        match format {
            YUY2 | UYVY => {
                let at = if format == YUY2 { [0, 1, 2, 3] } else { [1, 0, 3, 2] };
                for (s, d) in data[y * w * 2..][..w * 2].chunks_exact(4).zip(line.chunks_exact_mut(6)) {
                    let c = Chroma::new(s[at[1]], s[at[3]]);
                    c.put(s[at[0]], &mut d[..3]);
                    c.put(s[at[2]], &mut d[3..]);
                }
            }
            NV12 | I420 => {
                let ys = &data[y * w..][..w];
                for (x, (s, d)) in ys.chunks_exact(2).zip(line.chunks_exact_mut(6)).enumerate() {
                    let c = if format == NV12 {
                        let at = w * h + y / 2 * w + x * 2;
                        data.get(at..at + 2).map_or((128, 128), |c| (c[0], c[1]))
                    } else {
                        let at = w * h + y / 2 * (w / 2) + x;
                        (data.get(at).copied().unwrap_or(128), data.get(at + w * h / 4).copied().unwrap_or(128))
                    };
                    let c = Chroma::new(c.0, c.1);
                    c.put(s[0], &mut d[..3]);
                    c.put(s[1], &mut d[3..]);
                }
            }
            _ => {
                for (s, d) in data[y * w..][..w].iter().zip(line.chunks_exact_mut(3)) {
                    d.fill(*s);
                }
            }
        }
    }
    true
}

fn jpeg(width: u32, height: u32, data: &[u8], out: &mut Vec<u8>) -> bool {
    let Ok(img) = mmimage::jpeg::decode(data) else { return false };
    if (img.width, img.height) != (width, height) {
        return false;
    }
    let img = if img.bits == 24 { img } else { img.to_24() };
    let row = stride(width);
    out.resize(row * height as usize, 0);
    for (y, line) in out.chunks_exact_mut(row).rev().enumerate() {
        let from = img.row(y as u32);
        line.copy_from_slice(&from[..row]);
    }
    true
}

/// A Motion JPEG picture as a JPEG file any program reads: cameras leave
/// out the Huffman tables, which are always the standard ones.
pub fn jpeg_file(data: &[u8]) -> Option<Vec<u8>> {
    mmimage::jpeg::with_tables(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// White, black, and pure-ish red in each layout.
    #[test]
    fn colours() {
        let mut out = Vec::new();
        assert!(to_bgr(YUY2, 2, 2, &[235, 128, 16, 128, 82, 90, 82, 240], &mut out));
        // The bottom row (red) first.
        assert_eq!(out, [0, 1, 255, 0, 1, 255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0].map(|v: u8| v).to_vec());
        let same = out.clone();
        assert!(to_bgr(UYVY, 2, 2, &[128, 235, 128, 16, 90, 82, 240, 82], &mut out));
        assert_eq!(out, same);
        assert!(to_bgr(NV12, 2, 2, &[82, 82, 82, 82, 90, 240], &mut out));
        assert_eq!(out[..6], [0, 1, 255, 0, 1, 255]);
        let nv = out.clone();
        assert!(to_bgr(I420, 2, 2, &[82, 82, 82, 82, 90, 240], &mut out));
        assert_eq!(out, nv);
        assert!(to_bgr(GREY, 3, 1, &[1, 2, 3], &mut out));
        assert_eq!(out[..9], [1, 1, 1, 2, 2, 2, 3, 3, 3]);
        assert!(!to_bgr(YUY2, 2, 2, &[0; 7], &mut out));
        assert!(!to_bgr(0x1234, 2, 2, &[0; 99], &mut out));
    }

    #[test]
    fn motion_jpeg_without_tables() {
        let mut img = mmimage::Image::new(32, 16, 24);
        for y in 0..16 {
            for x in 0..32 {
                img.set_rgb(x, y, [x as u8 * 8, y as u8 * 16, 100]);
            }
        }
        let file = mmimage::jpeg::encode(&img, 90);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert!(to_bgr(MJPG, 32, 16, &file, &mut a));
        // As a camera sends it: no DHT segments.
        let mut bare = file[..2].to_vec();
        let mut at = 2;
        while file[at + 1] != 0xda {
            let len = 2 + u16::from_be_bytes([file[at + 2], file[at + 3]]) as usize;
            if file[at + 1] != 0xc4 {
                bare.extend(&file[at..at + len]);
            }
            at += len;
        }
        bare.extend(&file[at..]);
        assert!(bare.len() < file.len());
        assert!(to_bgr(MJPG, 32, 16, &bare, &mut b));
        assert_eq!(a, b);
        let whole = jpeg_file(&bare).unwrap();
        assert!(to_bgr(MJPG, 32, 16, &whole, &mut b));
        assert_eq!(a, b);
        assert!(whole.windows(2).any(|w| w == [0xff, 0xc4]));
        // One that has them stays as it is.
        assert_eq!(jpeg_file(&file).unwrap(), file);
        assert!(!to_bgr(MJPG, 16, 16, &file, &mut b));
    }
}
