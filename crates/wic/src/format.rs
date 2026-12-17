//! Pixel formats and conversion between them.
//!
//! WIC names a format by a GUID; most of them differ only in the last
//! byte, which is a [`Pf`]'s number here. The others have numbers from
//! 0x80 up.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pf(pub u8);

pub const DONT_CARE: Pf = Pf(0);
pub const INDEXED1: Pf = Pf(1);
pub const INDEXED2: Pf = Pf(2);
pub const INDEXED4: Pf = Pf(3);
pub const INDEXED8: Pf = Pf(4);
pub const BLACK_WHITE: Pf = Pf(5);
pub const GRAY2: Pf = Pf(6);
pub const GRAY4: Pf = Pf(7);
pub const GRAY8: Pf = Pf(8);
pub const BGR555: Pf = Pf(9);
pub const BGR565: Pf = Pf(0x0a);
pub const GRAY16: Pf = Pf(0x0b);
pub const BGR24: Pf = Pf(0x0c);
pub const RGB24: Pf = Pf(0x0d);
pub const BGR32: Pf = Pf(0x0e);
pub const BGRA32: Pf = Pf(0x0f);
pub const PBGRA32: Pf = Pf(0x10);
pub const GRAY_FLOAT: Pf = Pf(0x11);
pub const BGR101010: Pf = Pf(0x14);
pub const RGB48: Pf = Pf(0x15);
pub const RGBA64: Pf = Pf(0x16);
pub const PRGBA64: Pf = Pf(0x17);
pub const RGBA_FLOAT: Pf = Pf(0x19);
pub const PRGBA_FLOAT: Pf = Pf(0x1a);
pub const RGB_FLOAT: Pf = Pf(0x1b);
pub const CMYK32: Pf = Pf(0x1c);
pub const ALPHA8: Pf = Pf(0x80);
pub const BGRA5551: Pf = Pf(0x81);
pub const RGB32: Pf = Pf(0x82);
pub const RGBA32: Pf = Pf(0x83);
pub const PRGBA32: Pf = Pf(0x84);
pub const BGR48: Pf = Pf(0x85);
pub const BGRA64: Pf = Pf(0x86);
pub const PBGRA64: Pf = Pf(0x87);

/// 6fddc324-4e03-4bfe-b185-3d77768dc9xx.
const FAMILY: [u8; 15] = [0x24, 0xc3, 0xdd, 0x6f, 0x03, 0x4e, 0xfe, 0x4b, 0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9];

const OTHERS: [(Pf, [u8; 16]); 8] = [
    (ALPHA8, [0x16, 0x01, 0xcd, 0xe6, 0xba, 0xee, 0x61, 0x41, 0xaa, 0x85, 0x27, 0xdd, 0x9f, 0xb3, 0xa8, 0x95]),
    (BGRA5551, [0x2b, 0x7c, 0xec, 0x05, 0xe6, 0xf1, 0x61, 0x49, 0xad, 0x46, 0xe1, 0xcc, 0x81, 0x0a, 0x87, 0xd2]),
    (RGB32, [0x95, 0x6b, 0x8c, 0xd9, 0xfe, 0x3e, 0xd6, 0x47, 0xbb, 0x25, 0xeb, 0x17, 0x48, 0xab, 0x0c, 0xf1]),
    (RGBA32, [0x2d, 0xad, 0xc7, 0xf5, 0x8d, 0x6a, 0xdd, 0x43, 0xa7, 0xa8, 0xa2, 0x99, 0x35, 0x26, 0x1a, 0xe9]),
    (PRGBA32, [0x50, 0xa6, 0xc4, 0x3c, 0x27, 0xa5, 0x37, 0x4d, 0xa9, 0x16, 0x31, 0x42, 0xc7, 0xeb, 0xed, 0xba]),
    (BGR48, [0x84, 0xa3, 0x05, 0xe6, 0x68, 0xb4, 0xce, 0x46, 0xbb, 0x2e, 0x36, 0xf1, 0x80, 0xe6, 0x43, 0x13]),
    (BGRA64, [0x7c, 0xff, 0x62, 0x15, 0x52, 0xd3, 0xf9, 0x46, 0x97, 0x9e, 0x42, 0x97, 0x6b, 0x79, 0x22, 0x46]),
    (PBGRA64, [0x8e, 0x8e, 0x51, 0x8c, 0xec, 0xa4, 0x8b, 0x46, 0xae, 0x70, 0xc9, 0xa3, 0x5a, 0x9c, 0x55, 0x30]),
];

/// The formats known here, in the order listed to programs.
pub const ALL: [Pf; 33] = [
    INDEXED1, INDEXED2, INDEXED4, INDEXED8, BLACK_WHITE, GRAY2, GRAY4, GRAY8, BGR555, BGR565, GRAY16, BGR24, RGB24, BGR32, BGRA32, PBGRA32, GRAY_FLOAT, BGR101010, RGB48, RGBA64, PRGBA64,
    RGBA_FLOAT, PRGBA_FLOAT, RGB_FLOAT, CMYK32, ALPHA8, BGRA5551, RGB32, RGBA32, PRGBA32, BGR48, BGRA64, PBGRA64,
];

impl Pf {
    pub fn of_guid(g: &[u8; 16]) -> Option<Pf> {
        if g[..15] == FAMILY {
            let p = Pf(g[15]);
            return (p == DONT_CARE || ALL.contains(&p)).then_some(p);
        }
        OTHERS.iter().find(|o| o.1 == *g).map(|o| o.0)
    }

    pub fn guid(self) -> [u8; 16] {
        if let Some(o) = OTHERS.iter().find(|o| o.0 == self) {
            return o.1;
        }
        let mut g = [0; 16];
        g[..15].copy_from_slice(&FAMILY);
        g[15] = self.0;
        g
    }

    pub fn bpp(self) -> u32 {
        match self {
            INDEXED1 | BLACK_WHITE => 1,
            INDEXED2 | GRAY2 => 2,
            INDEXED4 | GRAY4 => 4,
            INDEXED8 | GRAY8 | ALPHA8 => 8,
            BGR555 | BGR565 | GRAY16 | BGRA5551 => 16,
            BGR24 | RGB24 => 24,
            RGB48 | BGR48 => 48,
            RGBA64 | PRGBA64 | BGRA64 | PBGRA64 => 64,
            RGBA_FLOAT | PRGBA_FLOAT | RGB_FLOAT => 128,
            DONT_CARE => 0,
            _ => 32,
        }
    }

    pub fn indexed(self) -> bool {
        (1..=4).contains(&self.0)
    }

    pub fn premultiplied(self) -> bool {
        matches!(self, PBGRA32 | PRGBA32 | PRGBA64 | PBGRA64 | PRGBA_FLOAT)
    }

    pub fn alpha(self) -> bool {
        self.premultiplied() || matches!(self, BGRA32 | RGBA32 | RGBA64 | BGRA64 | RGBA_FLOAT | ALPHA8 | BGRA5551)
    }

    pub fn channels(self) -> u32 {
        match self {
            _ if self.indexed() => 1,
            BLACK_WHITE | GRAY2 | GRAY4 | GRAY8 | GRAY16 | GRAY_FLOAT | ALPHA8 => 1,
            CMYK32 => 4,
            _ if self.alpha() => 4,
            _ => 3,
        }
    }

    /// A channel's bits, as a mask over the pixel's bytes: B, G, R, A in
    /// order of their place in the pixel.
    pub fn mask(self, ch: u32) -> Option<alloc::vec::Vec<u8>> {
        if ch >= self.channels() {
            return None;
        }
        let bits = |at: u32, n: u32| {
            let mut v = alloc::vec![0u8; self.bpp().div_ceil(8) as usize];
            for b in at..at + n {
                v[b as usize / 8] |= 1 << (b % 8);
            }
            Some(v)
        };
        match self {
            BGR555 => bits(ch * 5, 5),
            BGRA5551 => if ch < 3 { bits(ch * 5, 5) } else { bits(15, 1) },
            BGR565 => bits([0, 5, 11][ch as usize], [5, 6, 5][ch as usize]),
            BGR101010 => bits(ch * 10, 10),
            BGR32 | RGB32 => bits(ch * 8, 8),
            RGB_FLOAT => bits(ch * 32, 32),
            _ => {
                let n = self.bpp() / self.channels();
                bits(ch * n, n)
            }
        }
    }

    /// Bytes of a row, padded to 4.
    pub fn stride(self, w: u32) -> usize {
        ((w as u64 * self.bpp() as u64).div_ceil(32) * 4) as usize
    }
}

/// Copy `w` pixels of `bpp` bits from pixel `sx` of `s` to the start of
/// `d` (the bits after the last pixel of its last byte are 0).
pub fn copy_bits(s: &[u8], sx: u32, d: &mut [u8], w: u32, bpp: u32) {
    let bit = sx as usize * bpp as usize;
    let n = (w as usize * bpp as usize).div_ceil(8);
    let n = n.min(d.len());
    if bit % 8 == 0 {
        let at = bit / 8;
        let have = s.len().saturating_sub(at).min(n);
        d[..have].copy_from_slice(&s[at..at + have]);
        return;
    }
    let (at, sh) = (bit / 8, bit % 8);
    for (i, o) in d[..n].iter_mut().enumerate() {
        let a = s.get(at + i).copied().unwrap_or(0) as u16;
        let b = s.get(at + i + 1).copied().unwrap_or(0) as u16;
        *o = ((a << 8 | b) >> (8 - sh)) as u8;
    }
}

fn packed(s: &[u8], x: usize, bits: usize) -> u8 {
    let sh = 8 - bits - (x * bits) % 8;
    s[x * bits / 8] >> sh & ((1u16 << bits) - 1) as u8
}

fn put_packed(d: &mut [u8], x: usize, bits: usize, v: u8) {
    let sh = 8 - bits - (x * bits) % 8;
    let m = (((1u16 << bits) - 1) as u8) << sh;
    let b = &mut d[x * bits / 8];
    *b = *b & !m | v << sh & m;
}

/// The float formats are linear light (scRGB); 16-bit sRGB here.
fn from_linear(v: f32) -> u16 {
    let v = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
    let e = if v <= 0.0031308 { v * 12.92 } else { 1.055 * libm::powf(v, 1.0 / 2.4) - 0.055 };
    (e * 65535.0 + 0.5) as u16
}

fn to_linear(v: u16) -> f32 {
    let v = v as f32 / 65535.0;
    if v <= 0.04045 { v / 12.92 } else { libm::powf((v + 0.055) / 1.055, 2.4) }
}

fn unit(v: f32) -> u16 {
    (if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) } * 65535.0 + 0.5) as u16
}

const FULL: u16 = 0xffff;

fn unmul(c: [u16; 4]) -> [u16; 4] {
    match c[3] {
        FULL => c,
        0 => [0; 4],
        a => {
            let f = |v: u16| ((v as u32 * 65535 + a as u32 / 2) / a as u32).min(65535) as u16;
            [f(c[0]), f(c[1]), f(c[2]), a]
        }
    }
}

fn mul(c: [u16; 4]) -> [u16; 4] {
    let f = |v: u16| ((v as u64 * c[3] as u64 + 32767) / 65535) as u16;
    [f(c[0]), f(c[1]), f(c[2]), c[3]]
}

pub fn argb(c: u32) -> [u16; 4] {
    let f = |s: u32| (c >> s & 0xff) as u16 * 257;
    [f(16), f(8), f(0), f(24)]
}

fn to8(v: u16) -> u8 {
    ((v as u32 * 255 + 32895) >> 16) as u8
}

fn grey(c: [u16; 4]) -> u16 {
    // Rec. 601, as WIC's converter for the integer formats.
    ((c[0] as u32 * 19595 + c[1] as u32 * 38470 + c[2] as u32 * 7471 + 32768) >> 16) as u16
}

/// Pixel `x` as R, G, B, A (16 bits, not premultiplied).
pub fn get(s: &[u8], pf: Pf, pal: &[u32], x: usize) -> [u16; 4] {
    let w16 = |i: usize| u16::from_le_bytes([s[i], s[i + 1]]);
    let w32 = |i: usize| u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]);
    let fl = |i: usize| f32::from_bits(w32(i));
    let g = |v: u16| [v, v, v, FULL];
    let five = |v: u16| ((v & 31) as u32 * 65535 / 31) as u16;
    match pf {
        INDEXED1 | INDEXED2 | INDEXED4 | INDEXED8 => argb(pal.get(packed(s, x, pf.bpp() as usize) as usize).copied().unwrap_or(0xff00_0000)),
        BLACK_WHITE => g(packed(s, x, 1) as u16 * FULL),
        GRAY2 => g(packed(s, x, 2) as u16 * 0x5555),
        GRAY4 => g(packed(s, x, 4) as u16 * 0x1111),
        GRAY8 => g(s[x] as u16 * 257),
        ALPHA8 => [0, 0, 0, s[x] as u16 * 257],
        GRAY16 => g(w16(x * 2)),
        BGR555 | BGRA5551 => {
            let v = w16(x * 2);
            [five(v >> 10), five(v >> 5), five(v), if pf == BGRA5551 && v >> 15 == 0 { 0 } else { FULL }]
        }
        BGR565 => {
            let v = w16(x * 2);
            [five(v >> 11), ((v >> 5 & 63) as u32 * 65535 / 63) as u16, five(v), FULL]
        }
        BGR24 | RGB24 => {
            let p = &s[x * 3..x * 3 + 3];
            let c = [p[2] as u16 * 257, p[1] as u16 * 257, p[0] as u16 * 257, FULL];
            if pf == BGR24 { c } else { [c[2], c[1], c[0], FULL] }
        }
        BGR32 => {
            let mut c = argb(w32(x * 4));
            c[3] = FULL;
            c
        }
        BGRA32 => argb(w32(x * 4)),
        PBGRA32 => unmul(argb(w32(x * 4))),
        RGB32 | RGBA32 | PRGBA32 => {
            let c = argb(w32(x * 4));
            let c = [c[2], c[1], c[0], if pf == RGB32 { FULL } else { c[3] }];
            if pf == PRGBA32 { unmul(c) } else { c }
        }
        BGR101010 => {
            let v = w32(x * 4);
            let f = |s: u32| ((v >> s & 1023) * 65535 / 1023) as u16;
            [f(20), f(10), f(0), FULL]
        }
        RGB48 => [w16(x * 6), w16(x * 6 + 2), w16(x * 6 + 4), FULL],
        BGR48 => [w16(x * 6 + 4), w16(x * 6 + 2), w16(x * 6), FULL],
        RGBA64 | PRGBA64 | BGRA64 | PBGRA64 => {
            let i = x * 8;
            let mut c = [w16(i), w16(i + 2), w16(i + 4), w16(i + 6)];
            if matches!(pf, BGRA64 | PBGRA64) {
                c.swap(0, 2);
            }
            if pf.premultiplied() { unmul(c) } else { c }
        }
        GRAY_FLOAT => g(from_linear(fl(x * 4))),
        RGBA_FLOAT | PRGBA_FLOAT | RGB_FLOAT => {
            let i = x * 16;
            let a = if pf == RGB_FLOAT { 1.0 } else { fl(i + 12) };
            let d = if pf == PRGBA_FLOAT && a > 0.0 { a } else { 1.0 };
            [from_linear(fl(i) / d), from_linear(fl(i + 4) / d), from_linear(fl(i + 8) / d), unit(a)]
        }
        CMYK32 => {
            let p = &s[x * 4..x * 4 + 4];
            let f = |v: u8| ((255 - v as u32) * (255 - p[3] as u32) * 65535 / 65025) as u16;
            [f(p[0]), f(p[1]), f(p[2]), FULL]
        }
        _ => [0; 4],
    }
}

/// The palette entry nearest to a colour.
pub fn nearest(pal: &[u32], c: [u16; 4]) -> usize {
    let c = [to8(c[0]) as i32, to8(c[1]) as i32, to8(c[2]) as i32, to8(c[3]) as i32];
    let mut best = (i32::MAX, 0);
    for (i, &p) in pal.iter().enumerate() {
        let f = |s: u32| (p >> s & 0xff) as i32;
        let (r, g, b, a) = (f(16) - c[0], f(8) - c[1], f(0) - c[2], f(24) - c[3]);
        let mut d = a * a * 4;
        if c[3] != 0 || f(24) != 0 {
            d += 3 * r * r + 6 * g * g + b * b;
        }
        if d < best.0 {
            best = (d, i);
        }
    }
    best.1
}

/// Store R, G, B, A (16 bits, not premultiplied) as pixel `x`.
pub fn put(d: &mut [u8], pf: Pf, pal: &[u32], x: usize, c: [u16; 4]) {
    fn w(d: &mut [u8], i: usize, v: u16) {
        d[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    let five = |v: u16| ((v as u32 * 31 + 32767) / 65535) as u16;
    match pf {
        INDEXED1 | INDEXED2 | INDEXED4 | INDEXED8 => put_packed(d, x, pf.bpp() as usize, nearest(pal, c) as u8),
        BLACK_WHITE => put_packed(d, x, 1, (grey(c) >> 15) as u8),
        GRAY2 => put_packed(d, x, 2, ((grey(c) as u32 * 3 + 32767) / 65535) as u8),
        GRAY4 => put_packed(d, x, 4, ((grey(c) as u32 * 15 + 32767) / 65535) as u8),
        GRAY8 => d[x] = to8(grey(c)),
        ALPHA8 => d[x] = to8(c[3]),
        GRAY16 => w(d, x * 2, grey(c)),
        BGR555 | BGRA5551 => {
            let a = if pf == BGR555 { 0 } else { c[3] >> 15 << 15 };
            w(d, x * 2, a | five(c[0]) << 10 | five(c[1]) << 5 | five(c[2]))
        }
        BGR565 => w(d, x * 2, five(c[0]) << 11 | ((c[1] as u32 * 63 + 32767) / 65535) as u16 * 32 | five(c[2])),
        BGR24 | RGB24 => {
            let mut p = [to8(c[2]), to8(c[1]), to8(c[0])];
            if pf == RGB24 {
                p.swap(0, 2);
            }
            d[x * 3..x * 3 + 3].copy_from_slice(&p);
        }
        BGR32 | BGRA32 | PBGRA32 | RGB32 | RGBA32 | PRGBA32 => {
            let c = if pf.premultiplied() { mul(c) } else { c };
            let mut p = [to8(c[2]), to8(c[1]), to8(c[0]), if matches!(pf, BGR32 | RGB32) { 255 } else { to8(c[3]) }];
            if matches!(pf, RGB32 | RGBA32 | PRGBA32) {
                p.swap(0, 2);
            }
            d[x * 4..x * 4 + 4].copy_from_slice(&p);
        }
        BGR101010 => {
            let f = |v: u16| (v as u32 * 1023 + 32767) / 65535;
            d[x * 4..x * 4 + 4].copy_from_slice(&(f(c[0]) << 20 | f(c[1]) << 10 | f(c[2])).to_le_bytes());
        }
        RGB48 | BGR48 => {
            let c = if pf == RGB48 { c } else { [c[2], c[1], c[0], 0] };
            (0..3).for_each(|i| w(d, x * 6 + i * 2, c[i]));
        }
        RGBA64 | PRGBA64 | BGRA64 | PBGRA64 => {
            let mut c = if pf.premultiplied() { mul(c) } else { c };
            if matches!(pf, BGRA64 | PBGRA64) {
                c.swap(0, 2);
            }
            (0..4).for_each(|i| w(d, x * 8 + i * 2, c[i]));
        }
        GRAY_FLOAT => d[x * 4..x * 4 + 4].copy_from_slice(&to_linear(grey(c)).to_le_bytes()),
        RGBA_FLOAT | PRGBA_FLOAT | RGB_FLOAT => {
            let a = if pf == RGB_FLOAT { 1.0 } else { c[3] as f32 / 65535.0 };
            let m = if pf == PRGBA_FLOAT { a } else { 1.0 };
            for (i, v) in [to_linear(c[0]) * m, to_linear(c[1]) * m, to_linear(c[2]) * m, a].into_iter().enumerate() {
                d[x * 16 + i * 4..x * 16 + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        CMYK32 => {
            let (r, g, b) = (to8(c[0]), to8(c[1]), to8(c[2]));
            let m = r.max(g).max(b);
            let f = |v: u8| if m == 0 { 0 } else { ((m - v) as u32 * 255 / m as u32) as u8 };
            d[x * 4..x * 4 + 4].copy_from_slice(&[f(r), f(g), f(b), 255 - m]);
        }
        _ => {}
    }
}

/// Whether [`convert_row`] can go from one format to the other.
pub fn can_convert(s: Pf, d: Pf) -> bool {
    ALL.contains(&s) && ALL.contains(&d)
}

/// Convert the `w` pixels of `s` (from its first) to `d`. Both rows must
/// be long enough.
pub fn convert_row(s: &[u8], sf: Pf, spal: &[u32], d: &mut [u8], df: Pf, dpal: &[u32], w: usize) {
    if sf == df && (!sf.indexed() || spal == dpal) {
        let n = (w * sf.bpp() as usize).div_ceil(8);
        d[..n].copy_from_slice(&s[..n]);
        return;
    }
    // The usual ones, quickly.
    let px = |i: usize| u32::from_le_bytes([s[i * 4], s[i * 4 + 1], s[i * 4 + 2], s[i * 4 + 3]]);
    let d32 = matches!(df, BGR32 | BGRA32 | PBGRA32);
    match (sf, df) {
        (BGR32, BGRA32 | PBGRA32) | (BGRA32, BGR32) => {
            for (i, o) in d[..w * 4].chunks_exact_mut(4).enumerate() {
                o.copy_from_slice(&(px(i) | 0xff00_0000).to_le_bytes());
            }
        }
        (BGRA32, PBGRA32) => {
            for (i, o) in d[..w * 4].chunks_exact_mut(4).enumerate() {
                let c = px(i);
                let a = c >> 24;
                let f = |s: u32| ((c >> s & 0xff) * a + 127) / 255;
                let v = match a {
                    255 => c,
                    0 => 0,
                    _ => a << 24 | f(16) << 16 | f(8) << 8 | f(0),
                };
                o.copy_from_slice(&v.to_le_bytes());
            }
        }
        (BGR24, BGR32 | BGRA32 | PBGRA32) => {
            for (o, i) in d[..w * 4].chunks_exact_mut(4).zip(s.chunks_exact(3)) {
                o.copy_from_slice(&[i[0], i[1], i[2], 255]);
            }
        }
        (GRAY8, BGR32 | BGRA32 | PBGRA32) => {
            for (o, &v) in d[..w * 4].chunks_exact_mut(4).zip(s) {
                o.copy_from_slice(&[v, v, v, 255]);
            }
        }
        _ if d32 && sf.indexed() => {
            let mut t = [[0, 0, 0, 255]; 256];
            for (i, e) in t.iter_mut().enumerate().take(spal.len()) {
                put(e, df, &[], 0, argb(spal[i]));
            }
            let b = sf.bpp() as usize;
            for (x, o) in d[..w * 4].chunks_exact_mut(4).enumerate() {
                o.copy_from_slice(&t[packed(s, x, b) as usize]);
            }
        }
        _ => {
            let mut last = None;
            for x in 0..w {
                let c = get(s, sf, spal, x);
                // Looking in the palette is slow: the same colour again?
                match last {
                    Some((l, i)) if df.indexed() && l == c => put_packed(d, x, df.bpp() as usize, i),
                    _ => {
                        put(d, df, dpal, x, c);
                        if df.indexed() {
                            last = Some((c, packed(d, x, df.bpp() as usize)));
                        }
                    }
                }
            }
        }
    }
}
