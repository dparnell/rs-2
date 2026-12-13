//! LZX as cabinets use it (compression type 3, window 2^15..2^21): the
//! bit stream goes on across a folder's data blocks; every block of output
//! (a frame, 32 KB but the last) ends with the input realigned to 16 bits.
//! Follows the LZX DELTA specification [MS-PATCH] as libmspack reads it.

use alloc::vec;
use alloc::vec::Vec;

const MIN_MATCH: usize = 2;
const NUM_CHARS: usize = 256;
const PRETREE_NUM: usize = 20;
const ALIGNED_NUM: usize = 8;
const NUM_PRIMARY_LENGTHS: usize = 7;
const NUM_SECONDARY_LENGTHS: usize = 249;
const MAX_MAIN: usize = NUM_CHARS + 50 * 8;

/// Where the compressed bytes come from: each call hands on the next ones
/// (one data block), or None at the end.
pub trait Input {
    fn more(&mut self, buf: &mut Vec<u8>) -> bool;
}

struct Bits<'a> {
    src: &'a mut dyn Input,
    buf: Vec<u8>,
    pos: usize,
    word: u32,
    n: u32,
    /// Bytes read past the end (0s): a few are fine at the very end.
    over: usize,
}

impl Bits<'_> {
    fn byte(&mut self) -> u8 {
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
            while self.buf.is_empty() {
                if !self.src.more(&mut self.buf) {
                    self.over += 1;
                    return 0;
                }
            }
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        b
    }
    /// Make sure n bits are in the buffer, 16 at a time.
    fn ensure(&mut self, n: u32) {
        while self.n < n {
            let lo = self.byte() as u32;
            let hi = self.byte() as u32;
            self.word |= ((hi << 8) | lo) << (16 - self.n);
            self.n += 16;
        }
    }
    fn peek(&self, n: u32) -> u32 {
        self.word >> (32 - n)
    }
    fn remove(&mut self, n: u32) {
        self.word = if n >= 32 { 0 } else { self.word << n };
        self.n -= n;
    }
    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if n > 16 {
            let hi = self.read(16);
            return (hi << (n - 16)) | self.read(n - 16);
        }
        self.ensure(n);
        let v = self.peek(n);
        self.remove(n);
        v
    }
}

/// A canonical Huffman code, MSB first, found with one look at 16 bits.
struct Tree {
    /// symbol << 8 | length, by the next 16 bits; 0 for a hole.
    table: Vec<u32>,
    empty: bool,
}

impl Tree {
    fn new() -> Tree {
        Tree { table: Vec::new(), empty: true }
    }
    fn build(&mut self, lens: &[u8]) -> bool {
        let mut count = [0u32; 17];
        for &l in lens {
            count[l as usize] += 1;
        }
        count[0] = 0;
        if count.iter().all(|&c| c == 0) {
            self.empty = true;
            return true;
        }
        self.empty = false;
        let mut next = [0u32; 18];
        let mut code = 0u32;
        for l in 1..=16 {
            code = (code + count[l - 1]) << 1;
            next[l] = code;
        }
        // The codes must not overflow 16 bits.
        if next[16] + count[16] > 1 << 16 {
            return false;
        }
        if self.table.len() != 1 << 16 {
            self.table = vec![0; 1 << 16];
        } else {
            self.table.fill(0);
        }
        for (sym, &l) in lens.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = l as u32;
            let c = next[l as usize];
            next[l as usize] += 1;
            let start = (c << (16 - l)) as usize;
            let n = 1usize << (16 - l);
            let v = ((sym as u32) << 8) | l;
            self.table[start..start + n].fill(v);
        }
        true
    }
    fn decode(&self, b: &mut Bits) -> Option<usize> {
        if self.empty {
            return None;
        }
        b.ensure(16);
        let v = self.table[b.peek(16) as usize];
        if v == 0 {
            return None;
        }
        b.remove(v & 0xff);
        Some((v >> 8) as usize)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Damaged;

pub struct Lzx {
    window: Vec<u8>,
    wpos: usize,
    r: [usize; 3],
    main_elements: usize,
    header_read: bool,
    block_type: u32,
    block_remaining: usize,
    block_length: usize,
    intel_filesize: i32,
    intel_curpos: i32,
    intel_started: bool,
    frame: u32,
    main_len: Vec<u8>,
    length_len: Vec<u8>,
    aligned_len: [u8; ALIGNED_NUM],
    main: Tree,
    length: Tree,
    aligned: Tree,
    pre: Tree,
    /// The bit buffer between frames.
    bits: (u32, u32),
    extra_bits: [u8; 52],
    position_base: [u32; 52],
}

impl Lzx {
    /// window_bits: 15..=21 (the compression type's bits 8..12).
    pub fn new(window_bits: u32) -> Option<Lzx> {
        if !(15..=21).contains(&window_bits) {
            return None;
        }
        let slots = match window_bits {
            21 => 50,
            20 => 42,
            w => (w * 2) as usize,
        };
        let mut extra_bits = [0u8; 52];
        let mut j = 0u8;
        let mut i = 0;
        while i < 52 {
            extra_bits[i] = j;
            extra_bits[i + 1] = j;
            if i != 0 && j < 17 {
                j += 1;
            }
            i += 2;
        }
        let mut position_base = [0u32; 52];
        let mut p = 0u32;
        for i in 0..52 {
            position_base[i] = p;
            p = p.wrapping_add(1 << extra_bits[i]);
        }
        Some(Lzx {
            window: vec![0; 1 << window_bits],
            wpos: 0,
            r: [1, 1, 1],
            main_elements: NUM_CHARS + slots * 8,
            header_read: false,
            block_type: 0,
            block_remaining: 0,
            block_length: 0,
            intel_filesize: 0,
            intel_curpos: 0,
            intel_started: false,
            frame: 0,
            main_len: vec![0; MAX_MAIN],
            length_len: vec![0; NUM_SECONDARY_LENGTHS],
            aligned_len: [0; ALIGNED_NUM],
            main: Tree::new(),
            length: Tree::new(),
            aligned: Tree::new(),
            pre: Tree::new(),
            bits: (0, 0),
            extra_bits,
            position_base,
        })
    }

    /// Start at frame `n` of a stream (a CHM's reset point: a fresh
    /// decoder there, the E8 translation's position where it would be).
    pub fn start_at_frame(&mut self, n: u32) {
        self.frame = n;
        self.intel_curpos = (n as i32).wrapping_mul(32768);
    }

    fn read_lengths(&mut self, b: &mut Bits, which: u8, first: usize, last: usize) -> Result<(), Damaged> {
        let mut pre = [0u8; PRETREE_NUM];
        for p in pre.iter_mut() {
            *p = b.read(4) as u8;
        }
        if !self.pre.build(&pre) {
            return Err(Damaged);
        }
        let lens: &mut [u8] = if which == 0 { &mut self.main_len } else { &mut self.length_len };
        let mut x = first;
        while x < last {
            let z = self.pre.decode(b).ok_or(Damaged)?;
            match z {
                17 => {
                    let y = b.read(4) as usize + 4;
                    let e = (x + y).min(last);
                    lens[x..e].fill(0);
                    x = e;
                }
                18 => {
                    let y = b.read(5) as usize + 20;
                    let e = (x + y).min(last);
                    lens[x..e].fill(0);
                    x = e;
                }
                19 => {
                    let y = b.read(1) as usize + 4;
                    let z = self.pre.decode(b).ok_or(Damaged)?;
                    if z > 16 {
                        return Err(Damaged);
                    }
                    let mut v = lens[x] as i32 - z as i32;
                    if v < 0 {
                        v += 17;
                    }
                    let e = (x + y).min(last);
                    lens[x..e].fill(v as u8);
                    x = e;
                }
                _ => {
                    let mut v = lens[x] as i32 - z as i32;
                    if v < 0 {
                        v += 17;
                    }
                    lens[x] = v as u8;
                    x += 1;
                }
            }
        }
        Ok(())
    }

    /// Decompress one frame of `size` bytes (32768 but for the last) from
    /// the input into `out` (cleared first).
    pub fn frame(&mut self, src: &mut dyn Input, carry: &mut Vec<u8>, carry_pos: &mut usize, size: usize, out: &mut Vec<u8>) -> Result<(), Damaged> {
        let mut b = Bits { src, buf: core::mem::take(carry), pos: *carry_pos, word: self.bits.0, n: self.bits.1, over: 0 };
        let r = self.frame_inner(&mut b, size, out);
        self.bits = (b.word, b.n);
        *carry = core::mem::take(&mut b.buf);
        *carry_pos = b.pos;
        r?;
        if b.over > 4 {
            return Err(Damaged);
        }
        Ok(())
    }

    fn frame_inner(&mut self, b: &mut Bits, size: usize, out: &mut Vec<u8>) -> Result<(), Damaged> {
        out.clear();
        let wsize = self.window.len();
        if !self.header_read {
            if b.read(1) == 1 {
                let hi = b.read(16);
                let lo = b.read(16);
                self.intel_filesize = ((hi << 16) | lo) as i32;
            }
            self.header_read = true;
        }
        let frame_start = self.wpos;
        let mut left = size;
        while left > 0 {
            if self.block_remaining == 0 {
                // An uncompressed block of odd length has a byte of padding.
                if self.block_type == 3 && self.block_length & 1 == 1 {
                    b.byte();
                    b.n = 0;
                    b.word = 0;
                }
                self.block_type = b.read(3);
                let hi = b.read(16);
                let lo = b.read(8);
                self.block_remaining = ((hi << 8) | lo) as usize;
                self.block_length = self.block_remaining;
                match self.block_type {
                    2 => {
                        for i in 0..ALIGNED_NUM {
                            self.aligned_len[i] = b.read(3) as u8;
                        }
                        if !self.aligned.build(&self.aligned_len) {
                            return Err(Damaged);
                        }
                        self.read_trees(b)?;
                    }
                    1 => self.read_trees(b)?,
                    3 => {
                        self.intel_started = true;
                        if b.n == 0 {
                            b.ensure(16);
                        }
                        b.n = 0;
                        b.word = 0;
                        let mut rr = [0usize; 3];
                        for v in rr.iter_mut() {
                            let mut x = 0u32;
                            for k in 0..4 {
                                x |= (b.byte() as u32) << (8 * k);
                            }
                            *v = x as usize;
                        }
                        self.r = rr;
                    }
                    _ => return Err(Damaged),
                }
            }
            let mut run = self.block_remaining.min(left);
            self.block_remaining -= run;
            left -= run;
            if self.block_type == 3 {
                while run > 0 {
                    self.window[self.wpos] = b.byte();
                    self.wpos = (self.wpos + 1) & (wsize - 1);
                    run -= 1;
                }
                continue;
            }
            let aligned = self.block_type == 2;
            // A match may run past the run's end; the overrun is taken
            // off the next run (as libmspack does).
            let mut done = 0usize;
            while done < run {
                let me = self.main.decode(b).ok_or(Damaged)?;
                if me < NUM_CHARS {
                    self.window[self.wpos] = me as u8;
                    self.wpos = (self.wpos + 1) & (wsize - 1);
                    done += 1;
                    continue;
                }
                let me = me - NUM_CHARS;
                let mut len = me & NUM_PRIMARY_LENGTHS;
                if len == NUM_PRIMARY_LENGTHS {
                    len += self.length.decode(b).ok_or(Damaged)?;
                }
                len += MIN_MATCH;
                let slot = me >> 3;
                let off = if slot > 2 {
                    let extra = self.extra_bits[slot] as u32;
                    let mut o = self.position_base[slot] as usize - 2;
                    if aligned {
                        if extra > 3 {
                            o += (b.read(extra - 3) as usize) << 3;
                            o += self.aligned.decode(b).ok_or(Damaged)?;
                        } else if extra == 3 {
                            o += self.aligned.decode(b).ok_or(Damaged)?;
                        } else if extra > 0 {
                            o += b.read(extra) as usize;
                        } else {
                            o = 1;
                        }
                    } else if slot == 3 {
                        o = 1;
                    } else {
                        o += b.read(extra) as usize;
                    }
                    self.r[2] = self.r[1];
                    self.r[1] = self.r[0];
                    self.r[0] = o;
                    o
                } else if slot == 0 {
                    self.r[0]
                } else {
                    let o = self.r[slot];
                    self.r[slot] = self.r[0];
                    self.r[0] = o;
                    o
                };
                if off == 0 || off > wsize {
                    return Err(Damaged);
                }
                let mut from = (self.wpos + wsize - off) & (wsize - 1);
                for _ in 0..len {
                    self.window[self.wpos] = self.window[from];
                    self.wpos = (self.wpos + 1) & (wsize - 1);
                    from = (from + 1) & (wsize - 1);
                }
                done += len;
            }
            if done > run {
                // The match crossed into what the block has left.
                let over = done - run;
                if over > self.block_remaining {
                    return Err(Damaged);
                }
                self.block_remaining -= over;
                if over > left {
                    return Err(Damaged);
                }
                left -= over;
            }
        }
        // Realign the input to 16 bits.
        if b.n > 0 {
            b.ensure(16);
        }
        let n = b.n & 15;
        if n > 0 {
            b.remove(n);
        }
        // The frame's bytes, from the window.
        let mut p = frame_start;
        for _ in 0..size {
            out.push(self.window[p]);
            p = (p + 1) & (wsize - 1);
        }
        // Undo the E8 (CALL) translation.
        if self.intel_started && self.intel_filesize != 0 && size > 10 && self.frame < 32768 {
            let mut curpos = self.intel_curpos;
            let mut i = 0;
            while i < size - 10 {
                if out[i] != 0xE8 {
                    curpos += 1;
                    i += 1;
                    continue;
                }
                let abs = i32::from_le_bytes([out[i + 1], out[i + 2], out[i + 3], out[i + 4]]);
                if abs >= -curpos && abs < self.intel_filesize {
                    let rel = if abs >= 0 { abs - curpos } else { abs + self.intel_filesize };
                    out[i + 1..i + 5].copy_from_slice(&rel.to_le_bytes());
                }
                i += 5;
                curpos += 5;
            }
        }
        self.intel_curpos += size as i32;
        self.frame += 1;
        Ok(())
    }

    fn read_trees(&mut self, b: &mut Bits) -> Result<(), Damaged> {
        let me = self.main_elements;
        self.read_lengths(b, 0, 0, NUM_CHARS)?;
        self.read_lengths(b, 0, NUM_CHARS, me)?;
        if !self.main.build(&self.main_len[..me]) || self.main.empty {
            return Err(Damaged);
        }
        if self.main_len[0xE8] != 0 {
            self.intel_started = true;
        }
        self.read_lengths(b, 1, 0, NUM_SECONDARY_LENGTHS)?;
        if !self.length.build(&self.length_len) {
            return Err(Damaged);
        }
        Ok(())
    }
}
