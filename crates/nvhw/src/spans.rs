//! What is where in an address space: spans that do not overlap, each
//! with a value (the memory mapped there, which has to be kept).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub struct Spans<T>(BTreeMap<u64, (u64, T)>);

impl<T> Default for Spans<T> {
    fn default() -> Self {
        Spans(BTreeMap::new())
    }
}

impl<T: Clone> Spans<T> {
    /// Where the spans that meet `at` to `end` start.
    fn meet(&self, at: u64, end: u64) -> Vec<u64> {
        let before = self.0.range(..at).next_back().filter(|(a, s)| *a + s.0 > at).map(|(a, _)| *a);
        before.into_iter().chain(self.0.range(at..end.max(at)).map(|(a, _)| *a)).collect()
    }

    /// Nothing is there any more. The values of what was, also of spans
    /// of which a part stays.
    pub fn cut(&mut self, at: u64, len: u64) -> Vec<T> {
        let end = at + len;
        let mut out = Vec::new();
        for start in self.meet(at, end) {
            let (n, v) = self.0.remove(&start).expect("found just now");
            if start < at {
                self.0.insert(start, (at - start, v.clone()));
            }
            if start + n > end {
                self.0.insert(end, (start + n - end, v.clone()));
            }
            out.push(v);
        }
        out
    }

    /// `v` is there now, and nothing else: what was, as [`Spans::cut`].
    pub fn put(&mut self, at: u64, len: u64, v: T) -> Vec<T> {
        let out = self.cut(at, len);
        if len > 0 {
            self.0.insert(at, (len, v));
        }
        out
    }

    /// `at` to `at + len` in parts: from, how long, whether a span is
    /// there.
    pub fn parts(&self, at: u64, len: u64) -> Vec<(u64, u64, bool)> {
        let end = at + len;
        let (mut at, mut out) = (at, Vec::new());
        for start in self.meet(at, end) {
            let to = (start + self.0[&start].0).min(end);
            if start > at {
                out.push((at, start - at, false));
                at = start;
            }
            out.push((at, to - at, true));
            at = to;
        }
        if at < end {
            out.push((at, end - at, false));
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans() {
        let mut s = Spans::default();
        assert!(s.put(10, 10, 'a').is_empty() && s.put(20, 10, 'b').is_empty());
        assert_eq!(s.parts(0, 40), [(0, 10, false), (10, 10, true), (20, 10, true), (30, 10, false)]);
        assert_eq!(s.parts(12, 3), [(12, 3, true)]);
        // Over the end of one and the start of the other.
        assert_eq!(s.put(15, 10, 'c'), ['a', 'b']);
        assert_eq!(s.0.iter().map(|(a, (n, v))| (*a, *n, *v)).collect::<Vec<_>>(), [(10, 5, 'a'), (15, 10, 'c'), (25, 5, 'b')]);
        // Out of the middle: both ends stay.
        assert_eq!(s.cut(17, 2), ['c']);
        assert_eq!(s.parts(15, 10), [(15, 2, true), (17, 2, false), (19, 6, true)]);
        assert_eq!(s.cut(0, 5), []);
        assert_eq!(s.cut(0, 100).len(), 4);
        assert!(s.is_empty() && s.parts(3, 0).is_empty());
    }
}
