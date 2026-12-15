//! The up-case table: how a volume compares names. Stored compressed
//! (runs of characters that map to themselves as `FFFF count`), with a
//! checksum in the root directory's up-case table entry. FORMAT writes a
//! table generated from Unicode's simple upper-case mappings.

use alloc::vec;
use alloc::vec::Vec;

/// The table expanded: one entry per UTF-16 code unit.
pub struct Upcase(pub Vec<u16>);

impl Upcase {
    pub fn identity() -> Self {
        Upcase((0..=0xffffu32).map(|c| c as u16).collect())
    }

    /// Expand a stored table (compressed or not).
    pub fn parse(data: &[u8]) -> Self {
        let mut t = Self::identity();
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let (mut i, mut c) = (0usize, 0usize);
        while i < units.len() && c < 0x10000 {
            if units[i] == 0xffff && i + 1 < units.len() {
                c += units[i + 1] as usize;
                i += 2;
            } else {
                t.0[c] = units[i];
                c += 1;
                i += 1;
            }
        }
        t
    }

    pub fn up(&self, c: u16) -> u16 {
        self.0[c as usize]
    }

    /// Do two names match, case ignored?
    pub fn eq(&self, a: &[u16], b: &[u16]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| x == y || self.up(x) == self.up(y))
    }

    /// The name hash of a stream extension entry.
    pub fn hash(&self, n: &[u16]) -> u16 {
        let mut h = 0u16;
        for &c in n {
            for b in self.up(c).to_le_bytes() {
                h = h.rotate_right(1).wrapping_add(b as u16);
            }
        }
        h
    }
}

/// The table FORMAT writes: Unicode's single-character upper-case
/// mappings of the basic multilingual plane, compressed.
pub fn generate() -> Vec<u8> {
    let map = |c: u32| -> u16 {
        let Some(ch) = char::from_u32(c) else { return c as u16 };
        let mut u = ch.to_uppercase();
        match (u.next(), u.next()) {
            // Only pairs that map back: not µ (whose capital is Greek
            // mu's), dotless i, long s or final sigma.
            (Some(x), None) if (x as u32) < 0x10000 && x.to_lowercase().eq(core::iter::once(ch)) => x as u16,
            _ => c as u16,
        }
    };
    let mut out: Vec<u16> = vec![];
    let mut c = 0u32;
    while c < 0x10000 {
        // A run of characters mapping to themselves.
        let mut n = 0u32;
        while c + n < 0x10000 && map(c + n) == (c + n) as u16 && n < 0xffff {
            n += 1;
        }
        if n > 2 {
            out.push(0xffff);
            out.push(n as u16);
            c += n;
        } else {
            out.push(map(c));
            c += 1;
        }
    }
    out.iter().flat_map(|u| u.to_le_bytes()).collect()
}
