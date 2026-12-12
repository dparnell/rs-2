//! Files compressed by Microsoft's COMPRESS: the "SZDD" format (a
//! 14-byte header, then LZSS with a 4 KB window that starts filled with
//! blanks), which setup programs copy and expand. WIN16's LZEXPAND and
//! W32KERN's LZ32 use it.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// The header's first 8 bytes.
pub const MAGIC: &[u8; 8] = b"SZDD\x88\xf0\x27\x33";

/// LZEXPAND/LZ32 error codes (as 32-bit values; Win16 takes the low word).
pub const LZERROR_BADINHANDLE: i32 = -1;
pub const LZERROR_BADOUTHANDLE: i32 = -2;
pub const LZERROR_READ: i32 = -3;
pub const LZERROR_WRITE: i32 = -4;
pub const LZERROR_GLOBALLOC: i32 = -5;
pub const LZERROR_BADVALUE: i32 = -7;

/// Whether `head` (at least 8 bytes) starts a compressed file.
pub fn is_compressed(head: &[u8]) -> bool {
    head.len() >= 8 && head[..8] == MAGIC[..]
}

/// The last character of the name the file had, which COMPRESS -r
/// replaced by "_" (0: none kept).
pub fn last_char(head: &[u8]) -> u8 {
    if head.len() >= 10 && is_compressed(head) { head[9] } else { 0 }
}

/// The name a compressed file expands to: its own with the kept last
/// character in place of a final "_".
pub fn expanded_name(name: &[u8], head: &[u8]) -> Vec<u8> {
    let mut n = name.to_vec();
    let c = last_char(head);
    if c != 0 && n.last() == Some(&b'_') {
        let k = n.len() - 1;
        n[k] = c;
    }
    n
}

/// Expand SZDD data (None if it is not SZDD).
pub fn expand(src: &[u8]) -> Option<Vec<u8>> {
    if src.len() < 14 || !is_compressed(src) {
        return None;
    }
    let size = u32::from_le_bytes([src[10], src[11], src[12], src[13]]) as usize;
    let mut out = Vec::with_capacity(size);
    let mut win = [b' '; 4096];
    let mut wp = 4096 - 16;
    let mut i = 14;
    while i < src.len() && out.len() < size {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if i >= src.len() || out.len() >= size {
                break;
            }
            if flags & (1 << bit) != 0 {
                let c = src[i];
                i += 1;
                out.push(c);
                win[wp] = c;
                wp = (wp + 1) & 4095;
            } else {
                if i + 1 >= src.len() {
                    break;
                }
                let (a, b) = (src[i] as usize, src[i + 1] as usize);
                i += 2;
                let mut p = a | (b & 0xf0) << 4;
                let n = (b & 0x0f) + 3;
                for _ in 0..n {
                    let c = win[p];
                    p = (p + 1) & 4095;
                    out.push(c);
                    win[wp] = c;
                    wp = (wp + 1) & 4095;
                }
            }
        }
    }
    out.truncate(size);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_match() {
        // "abcabcabc": three literals, then a 6-byte match at window
        // position 4080 (where the first literal went).
        let mut f = MAGIC.to_vec();
        f.extend_from_slice(&[b'A', b'X', 9, 0, 0, 0]);
        f.extend_from_slice(&[0b0000_0111, b'a', b'b', b'c', 0xf0, 0xf3]);
        assert_eq!(expand(&f).unwrap(), b"abcabcabc");
        assert_eq!(expanded_name(b"SETUP.EX_", &f), b"SETUP.EXX");
    }
}
