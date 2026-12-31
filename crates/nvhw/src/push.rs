//! Commands for a channel: methods (register-like numbers of the object on
//! a subchannel) and their values in a push buffer, which an entry of the
//! channel's ring points to.

use alloc::vec::Vec;

use crate::rm::Generation;
use crate::{Error, Result};

/// The subchannels: each engine's is always the same one.
const THREE_D: u32 = 0;
const COMPUTE: u32 = 1;
const INLINE: u32 = 2;
const TWO_D: u32 = 3;
const COPY: u32 = 4;
const SET_OBJECT: u32 = 0;
const REPORT: u32 = 0x158;
const SEMAPHORE: u32 = 0x240;
const LAUNCH: u32 = 0x300;
const OFFSETS: u32 = 0x400;
const LINE_LENGTH: u32 = 0x418;

/// The channel's own methods, on every subchannel.
const MEMORY_OPERATION: u32 = 0x28;
const CHANNEL_SEMAPHORE: u32 = 0x5c;

#[derive(Default)]
pub struct Push(pub Vec<u32>);

impl Push {
    /// `values` to the methods from `method` on.
    fn methods(&mut self, subchannel: u32, method: u32, values: &[u32]) {
        self.0.push(1 << 29 | (values.len() as u32) << 16 | subchannel << 13 | method >> 2);
        self.0.extend(values);
    }

    /// Once per channel, first: what is on the copy subchannel.
    pub fn use_copy(&mut self, g: &Generation) {
        self.methods(COPY, SET_OBJECT, &[g.copy]);
    }

    /// The same for a graphics channel's engines.
    pub fn use_graphics(&mut self, g: &Generation) {
        for (subchannel, class) in [(THREE_D, g.three_d), (COMPUTE, g.compute), (INLINE, g.inline), (TWO_D, crate::rm::TWO_D)] {
            self.methods(subchannel, SET_OBJECT, &[class]);
        }
    }

    /// The 3D engine writes `value` to the dword at `to` once all of its
    /// stages are done, or the compute engine does.
    pub fn report(&mut self, compute: bool, to: u64, value: u32) {
        let (subchannel, one_word) = if compute { (COMPUTE, 1 << 3) } else { (THREE_D, 0xf << 2 | 1 << 13) };
        self.methods(subchannel, REPORT, &[value, 0, to as u32, (to >> 32) as u32, one_word]);
    }

    /// Copy `len` bytes, then write `done` to the dword at `flag`, all
    /// addresses the channel's.
    pub fn copy(&mut self, from: u64, to: u64, len: u32, flag: u64, done: u32) {
        let hi = |a: u64| (a >> 32) as u32;
        self.methods(COPY, OFFSETS, &[hi(from), from as u32, hi(to), to as u32]);
        self.methods(COPY, LINE_LENGTH, &[len]);
        self.methods(COPY, SEMAPHORE, &[hi(flag), flag as u32, done]);
        // After what came before; everything visible, then the flag; both
        // sides plain memory; no compression of what is written.
        self.methods(COPY, LAUNCH, &[2 | 1 << 2 | 1 << 3 | 1 << 7 | 1 << 8 | 1 << 26]);
    }

    /// Copy a rectangle: `lines` of `len` bytes, each `pitches` bytes after
    /// the one before it, on the side it is read from and the other.
    pub fn copy_rectangle(&mut self, from: u64, to: u64, pitches: (u32, u32), len: u32, lines: u32) {
        let hi = |a: u64| (a >> 32) as u32;
        self.methods(COPY, OFFSETS, &[hi(from), from as u32, hi(to), to as u32, pitches.0, pitches.1, len, lines]);
        self.methods(COPY, LAUNCH, &[2 | 1 << 2 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 26]);
    }

    /// Once all the channel did before is done and to be seen by the
    /// processor, write `done` to the 8 bytes at `flag`.
    pub fn fence(&mut self, flag: u64, done: u64) {
        // MEMBAR, of the kind that takes system memory in.
        self.methods(0, MEMORY_OPERATION, &[0, 0, 0, 5 << 27]);
        // Release, after waiting for the engines, 64 bits.
        self.methods(0, CHANNEL_SEMAPHORE, &[flag as u32, (flag >> 32) as u32, done as u32, (done >> 32) as u32, 1 | 1 << 20 | 1 << 24]);
    }
}

/// [`ring_entry`]'s bit for commands that are read only once those before
/// them are done ("sync wait").
pub const NO_PREFETCH: u64 = 1 << 63;

/// The ring's entry for `dwords` commands at `at`.
pub fn ring_entry(at: u64, dwords: usize) -> Result<u64> {
    if at & 3 != 0 || at >> 40 != 0 || dwords == 0 || dwords >= 1 << 21 {
        return Err(Error::BadLayout);
    }
    Ok(at | (dwords as u64) << 42)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy() {
        let mut p = Push::default();
        p.use_copy(crate::rm::generation(crate::chip::Family::Blackwell).unwrap());
        p.copy(0x1_0000_1000, 0x2_0000_2000, 0x40_0000, 0x1_0000_0010, 7);
        assert_eq!(p.0[..2], [0x2001_8000, 0xcab5]);
        assert_eq!(p.0[2..7], [0x2004_8100, 1, 0x1000, 2, 0x2000]);
        assert_eq!(p.0[7..9], [0x2001_8106, 0x40_0000]);
        assert_eq!(p.0[9..13], [0x2003_8090, 1, 0x10, 7]);
        assert_eq!(p.0[13..], [0x2001_80c0, 0x0400_018e]);
    }

    #[test]
    fn rectangle() {
        let mut p = Push::default();
        p.copy_rectangle(0x1000, 0x1_0000_2000, (7680, 8192), 400, 30);
        assert_eq!(p.0, [0x2008_8100, 0, 0x1000, 1, 0x2000, 7680, 8192, 400, 30, 0x2001_80c0, 0x0400_0386]);
    }

    #[test]
    fn fence() {
        let mut p = Push::default();
        p.fence(0x80_0000_1008, 0x1_0000_0002);
        assert_eq!(p.0[..5], [0x2004_000a, 0, 0, 0, 0x2800_0000]);
        assert_eq!(p.0[5..], [0x2005_0017, 0x1008, 0x80, 2, 1, 0x0110_0001]);
    }

    #[test]
    fn entries() {
        assert_eq!(ring_entry(0x1_2345_6780, 15), Ok(0x1_2345_6780 | 15 << 42));
        assert!(ring_entry(1, 1).is_err() && ring_entry(1 << 40, 1).is_err() && ring_entry(0, 0).is_err());
    }
}
