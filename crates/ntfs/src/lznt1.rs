//! LZNT1, NTFS's compression (Microsoft's MS-XCA specification): the
//! data of a compression unit is a sequence of chunks, each standing for
//! 4096 bytes. A chunk starts with a 16-bit header: bit 15 set if it is
//! compressed, bits 0-11 its length (header included) minus 3; a header
//! of 0 ends the unit. A compressed chunk is groups of a flag byte and
//! eight items: a literal byte (flag bit 0) or a 16-bit back-reference
//! (bit 1) whose split between offset and length depends on how far the
//! chunk has got (the further, the more offset bits).

use crate::{corrupt, Result};

const CHUNK: usize = 4096;

/// Decompress `src` into `dst` (a whole compression unit; what no chunk
/// fills stays as it is).
pub fn decompress(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut p = 0;
    let mut chunk = 0;
    while p + 2 <= src.len() && chunk * CHUNK < dst.len() {
        let h = u16::from_le_bytes([src[p], src[p + 1]]);
        if h == 0 {
            break;
        }
        let len = (h & 0xfff) as usize + 1;
        let data = src.get(p + 2..p + 2 + len).ok_or_else(|| corrupt!())?;
        let end = ((chunk + 1) * CHUNK).min(dst.len());
        let out = &mut dst[chunk * CHUNK..end];
        if h & 0x8000 == 0 {
            let n = data.len().min(out.len());
            out[..n].copy_from_slice(&data[..n]);
        } else {
            chunk_decompress(data, out)?;
        }
        p += 2 + len;
        chunk += 1;
    }
    Ok(())
}

fn chunk_decompress(src: &[u8], out: &mut [u8]) -> Result<usize> {
    let (mut i, mut o) = (0usize, 0usize);
    while i < src.len() && o < out.len() {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if i >= src.len() || o >= out.len() {
                break;
            }
            if flags & (1 << bit) == 0 {
                out[o] = src[i];
                o += 1;
                i += 1;
                continue;
            }
            if i + 2 > src.len() {
                return Err(corrupt!());
            }
            let t = u16::from_le_bytes([src[i], src[i + 1]]);
            i += 2;
            if o == 0 {
                return Err(corrupt!());
            }
            // Length bits: 12 at the chunk's start, one fewer each time
            // the position passes a power of two from 16 on.
            let mut lbits = 12u32;
            let mut pos = o - 1;
            while pos >= 0x10 {
                lbits -= 1;
                pos >>= 1;
            }
            let off = (t >> lbits) as usize + 1;
            let len = (t & ((1 << lbits) - 1)) as usize + 3;
            if off > o {
                return Err(corrupt!());
            }
            for _ in 0..len {
                if o >= out.len() {
                    break;
                }
                out[o] = out[o - off];
                o += 1;
            }
        }
    }
    Ok(o)
}

/// Length bits of a back-reference made at chunk position `o` (> 0).
fn len_bits(o: usize) -> u32 {
    let mut lbits = 12u32;
    let mut pos = o - 1;
    while pos >= 0x10 {
        lbits -= 1;
        pos >>= 1;
    }
    lbits
}

/// Compress a compression unit: every 4096 bytes a chunk, compressed if
/// that makes it smaller, else stored.
pub fn compress(src: &[u8]) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec::Vec::with_capacity(src.len() / 2);
    for chunk in src.chunks(CHUNK) {
        let c = chunk_compress(chunk);
        match c {
            Some(c) => {
                out.extend_from_slice(&(0xb000 | (c.len() - 1) as u16).to_le_bytes());
                out.extend_from_slice(&c);
            }
            None => {
                out.extend_from_slice(&(0x3000 | (chunk.len() - 1) as u16).to_le_bytes());
                out.extend_from_slice(chunk);
            }
        }
    }
    out
}

/// A chunk's compressed items, or None if they are no smaller.
fn chunk_compress(src: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    const NONE: u16 = u16::MAX;
    const DEPTH: usize = 48;
    let n = src.len();
    let hash = |i: usize| ((src[i] as usize) << 7 ^ (src[i + 1] as usize) << 3 ^ src[i + 2] as usize) & 0xfff;
    let mut head = [NONE; 4096];
    let mut prev = alloc::vec![NONE; n];
    let insert = |i: usize, head: &mut [u16; 4096], prev: &mut [u16]| {
        if i + 3 <= n {
            let h = hash(i);
            prev[i] = head[h];
            head[h] = i as u16;
        }
    };
    let mut out = alloc::vec::Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let fp = out.len();
        out.push(0u8);
        let mut flags = 0u8;
        for bit in 0..8 {
            if i >= n {
                break;
            }
            let (mut best, mut boff) = (0usize, 0usize);
            if i > 0 && i + 3 <= n {
                let lbits = len_bits(i);
                let max_off = 1usize << (16 - lbits);
                let max_len = ((1usize << lbits) - 1 + 3).min(n - i);
                let mut c = head[hash(i)];
                for _ in 0..DEPTH {
                    if c == NONE {
                        break;
                    }
                    let j = c as usize;
                    if i - j > max_off {
                        break;
                    }
                    let mut l = 0;
                    while l < max_len && src[j + l] == src[i + l] {
                        l += 1;
                    }
                    if l > best {
                        best = l;
                        boff = i - j;
                        if l == max_len {
                            break;
                        }
                    }
                    c = prev[j];
                }
            }
            if best >= 3 {
                let lbits = len_bits(i);
                let t = ((boff - 1) << lbits | (best - 3)) as u16;
                out.extend_from_slice(&t.to_le_bytes());
                flags |= 1 << bit;
                for k in i..i + best {
                    insert(k, &mut head, &mut prev);
                }
                i += best;
            } else {
                out.push(src[i]);
                insert(i, &mut head, &mut prev);
                i += 1;
            }
        }
        out[fp] = flags;
        if out.len() >= n {
            return None;
        }
    }
    Some(out)
}
