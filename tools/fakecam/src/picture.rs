//! The camera's pictures: colour bars, a moving line, a number.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mmimage::Image;

use crate::descriptors::Mode;

const BARS: [[u8; 3]; 8] = [[235, 235, 235], [220, 220, 20], [20, 220, 220], [20, 220, 20], [220, 20, 220], [220, 20, 20], [20, 20, 220], [20, 20, 20]];

/// Pixel (x, y) of picture `n`.
fn pixel(w: u32, h: u32, x: u32, y: u32, n: u32) -> [u8; 3] {
    if y >= h * 7 / 8 {
        // The number, the highest bit at the left.
        return if n >> (3 - x * 4 / w) & 1 != 0 { [235; 3] } else { [20; 3] };
    }
    let line = h * 3 / 4 * n / 16;
    if y.abs_diff(line) < h / 60 {
        return [235; 3];
    }
    BARS[(x * 8 / w) as usize]
}

fn yuv(p: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = p.map(|v| v as f32);
    [16.0 + 0.257 * r + 0.504 * g + 0.098 * b, 128.0 - 0.148 * r - 0.291 * g + 0.439 * b, 128.0 + 0.439 * r - 0.368 * g - 0.071 * b].map(|v| v.round() as u8)
}

/// All 16 pictures of a mode, made once.
pub fn all(m: &Mode) -> Arc<Vec<Vec<u8>>> {
    type Made = Mutex<HashMap<(char, u32, u32), Arc<Vec<Vec<u8>>>>>;
    static MADE: OnceLock<Made> = OnceLock::new();
    let mut made = MADE.get_or_init(Default::default).lock().unwrap();
    made.entry((m.kind, m.width, m.height)).or_insert_with(|| Arc::new((0..16).map(|n| one(m, n)).collect())).clone()
}

fn one(m: &Mode, n: u32) -> Vec<u8> {
    let (w, h) = (m.width, m.height);
    let at = |x: u32, y: u32| pixel(w, h, x, y, n);
    match m.kind {
        'M' => {
            let mut i = Image::new(w, h, 24);
            for y in 0..h {
                for x in 0..w {
                    i.set_rgb(x, y, at(x, y));
                }
            }
            let mut b = mmimage::jpeg::encode(&i, 85);
            if crate::OPTIONS.notables {
                strip(&mut b);
            }
            // (Cameras fill up what they send.)
            b.extend([0; 7]);
            b
        }
        'Y' => (0..h).flat_map(|y| (0..w / 2).flat_map(move |x| [(x * 2, y), (x * 2 + 1, y)])).collect::<Vec<_>>().chunks(2).flat_map(|p| {
            let (a, b) = (yuv(at(p[0].0, p[0].1)), yuv(at(p[1].0, p[1].1)));
            [a[0], a[1], b[0], a[2]]
        }).collect(),
        'N' => {
            let mut b: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| yuv(at(x, y))[0]).collect();
            for y in 0..h / 2 {
                for x in 0..w / 2 {
                    b.extend(&yuv(at(x * 2, y * 2))[1..]);
                }
            }
            b
        }
        _ => (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (at(x, y).iter().map(|v| *v as u32).sum::<u32>() / 3) as u8).collect(),
    }
}

/// Take the Huffman tables (DHT segments) out of a JPEG file.
fn strip(b: &mut Vec<u8>) {
    let mut at = 2;
    while at + 4 < b.len() && b[at] == 0xff && b[at + 1] != 0xda {
        let n = 2 + u16::from_be_bytes([b[at + 2], b[at + 3]]) as usize;
        if b[at + 1] == 0xc4 {
            b.drain(at..at + n);
        } else {
            at += n;
        }
    }
}
