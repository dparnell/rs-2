//! Which parts of video memory are free.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Larger pieces start where a large page can.
const LARGE: u64 = crate::mmu::LARGE;
const SMALL: u64 = 0x1000;

pub struct Ranges {
    /// Where, how long; never two that touch.
    free: BTreeMap<u64, u64>,
    pub left: u64,
}

impl Ranges {
    pub fn new(at: u64, len: u64) -> Ranges {
        let mut r = Ranges { free: BTreeMap::new(), left: 0 };
        let first = at.next_multiple_of(SMALL);
        let end = (at + len) / SMALL * SMALL;
        if end > first {
            r.give(first, end - first);
        }
        r
    }

    /// `len` bytes in one piece.
    pub fn take(&mut self, len: u64, align: u64) -> Option<u64> {
        let len = len.max(1).checked_next_multiple_of(SMALL)?;
        let align = align.max(SMALL);
        let (base, size, at) = self.free.iter().find_map(|(&base, &size)| {
            let at = base.checked_next_multiple_of(align)?;
            (at.checked_add(len)? <= base + size).then_some((base, size, at))
        })?;
        self.free.remove(&base);
        if at > base {
            self.free.insert(base, at - base);
        }
        if at + len < base + size {
            self.free.insert(at + len, base + size - at - len);
        }
        self.left -= len;
        Some(at)
    }

    /// `len` bytes in as many pieces as it takes, in order; all or none.
    pub fn take_pieces(&mut self, len: u64) -> Option<Vec<(u64, u64)>> {
        let len = len.max(1).checked_next_multiple_of(SMALL)?;
        if len > self.left {
            return None;
        }
        let align = if len >= LARGE { LARGE } else { SMALL };
        if let Some(at) = self.take(len, align) {
            return Some(alloc::vec![(at, len)]);
        }
        let mut pieces = Vec::new();
        let mut missing = len;
        while missing > 0 {
            let (&at, &size) = self.free.iter().max_by_key(|e| *e.1).expect("as much as is left");
            let part = size.min(missing);
            self.free.remove(&at);
            if part < size {
                self.free.insert(at + part, size - part);
            }
            self.left -= part;
            missing -= part;
            pieces.push((at, part));
        }
        Some(pieces)
    }

    pub fn give(&mut self, at: u64, len: u64) {
        let (mut at, mut size) = (at, len);
        if let Some((&before, &n)) = self.free.range(..at).next_back() {
            debug_assert!(before + n <= at);
            if before + n == at {
                self.free.remove(&before);
                (at, size) = (before, size + n);
            }
        }
        if let Some(n) = self.free.remove(&(at + size)) {
            size += n;
        }
        self.free.insert(at, size);
        self.left += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_piece() {
        let mut r = Ranges::new(0x1800, 0x80_0000);
        assert_eq!(r.left, 0x7f_f000);
        let a = r.take(1, 0).unwrap();
        let b = r.take(LARGE, LARGE).unwrap();
        assert_eq!((a, b), (0x2000, LARGE));
        assert_eq!(r.left, 0x7f_f000 - 0x1000 - LARGE);
        assert_eq!(r.take(0x80_0000, 0), None);
        r.give(a, 0x1000);
        r.give(b, LARGE);
        assert_eq!((r.free.len(), r.left), (1, 0x7f_f000));
    }

    #[test]
    fn pieces() {
        let mut r = Ranges::new(0, 16 * 0x1000);
        let all: Vec<_> = (0..16).map(|_| r.take(0x1000, 0).unwrap()).collect();
        assert!(r.take(1, 0).is_none() && r.take_pieces(1).is_none());
        // Every other page, and two together.
        all.iter().step_by(2).for_each(|&a| r.give(a, 0x1000));
        r.give(0x1000, 0x1000);
        let p = r.take_pieces(5 * 0x1000).unwrap();
        assert_eq!((p[0], p.iter().map(|p| p.1).sum::<u64>(), r.left), ((0, 0x3000), 0x5000, 4 * 0x1000));
        p.iter().for_each(|&(a, n)| r.give(a, n));
        assert_eq!(r.left, 9 * 0x1000);
        assert!(r.take_pieces(10 * 0x1000).is_none());
    }
}
