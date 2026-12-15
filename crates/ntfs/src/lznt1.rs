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
