//! Colours onto pixels.

/// A pixel's colour with its channels multiplied by its opacity.
pub fn mul(c: u32) -> u32 {
    let a = c >> 24;
    match a {
        255 => c,
        0 => 0,
        _ => {
            let f = |s: u32| (((c >> s & 255) * a + 127) / 255) << s;
            a << 24 | f(16) | f(8) | f(0)
        }
    }
}

pub fn unmul(c: u32) -> u32 {
    let a = c >> 24;
    match a {
        255 => c,
        0 => 0,
        _ => {
            let f = |s: u32| (((c >> s & 255) * 255 + a / 2) / a).min(255) << s;
            a << 24 | f(16) | f(8) | f(0)
        }
    }
}

/// `c` times `k` / 255, each channel.
pub fn scale(c: u32, k: u32) -> u32 {
    let k = k + (k >> 7);
    ((c & 0x00ff_00ff) * k + 0x0080_0080) >> 8 & 0x00ff_00ff | ((c >> 8 & 0x00ff_00ff) * k + 0x0080_0080) & 0xff00_ff00
}

/// `s` over `d`, both premultiplied.
pub fn over(s: u32, d: u32) -> u32 {
    s + scale(d, 255 - (s >> 24))
}

/// How a row's pixels are kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kept {
    /// Opaque, whatever the top byte says.
    Rgb,
    Argb,
    Premultiplied,
}

/// Colours (premultiplied), each as much as `cov` says, onto a row: over
/// what is there, or in its place (`copy`).
pub fn row(d: &mut [u32], kept: Kept, s: &[u32], cov: &[u8], copy: bool) {
    for ((d, &s), &c) in d.iter_mut().zip(s).zip(cov) {
        if c == 0 {
            continue;
        }
        if !copy || c < 255 {
            let part = if c == 255 { s } else { scale(s, c as u32) };
            if part >> 24 == 0 && !copy {
                continue;
            }
            let old = match kept {
                Kept::Rgb => *d | 0xff00_0000,
                Kept::Argb => mul(*d),
                Kept::Premultiplied => *d,
            };
            let new = if copy { add(part, scale(old, 255 - c as u32)) } else { add(part, scale(old, 255 - (part >> 24))) };
            *d = match kept {
                Kept::Rgb => new | 0xff00_0000,
                Kept::Argb => unmul(new),
                Kept::Premultiplied => new,
            };
        } else {
            *d = match kept {
                Kept::Rgb => s | 0xff00_0000,
                Kept::Argb => unmul(s),
                Kept::Premultiplied => s,
            };
        }
    }
}

/// A sum that stays within each channel.
fn add(a: u32, b: u32) -> u32 {
    let f = |s: u32| ((a >> s & 255) + (b >> s & 255)).min(255) << s;
    f(24) | f(16) | f(8) | f(0)
}
