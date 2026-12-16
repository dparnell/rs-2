//! Regions as lists of non-overlapping rectangles.

use alloc::vec::Vec;

use gpi::Rect;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub rects: Vec<Rect>,
}

/// From this many rectangles on, whole regions are combined in a sweep
/// (GPI's) rather than rectangle by rectangle, and fragments merged.
const MANY: usize = 32;

impl Region {
    pub fn new() -> Region {
        Region { rects: Vec::new() }
    }

    pub fn from_rect(r: Rect) -> Region {
        let mut g = Region::new();
        if !r.is_empty() {
            g.rects.push(r);
        }
        g
    }

    /// From rectangles that do not overlap already (a GPI region's), as
    /// they are: building with `add` costs a split per pair.
    pub fn from_disjoint(mut rects: Vec<Rect>) -> Region {
        rects.retain(|r| !r.is_empty());
        Region { rects }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Remove `r` from the region.
    pub fn subtract(&mut self, r: &Rect) {
        if self.rects.iter().all(|x| x.intersect(r).is_empty()) {
            return;
        }
        let mut out = Vec::new();
        for x in &self.rects {
            x.subtract(r, &mut out);
        }
        out.retain(|x| !x.is_empty());
        self.rects = out;
    }

    /// Remove another region from this one. Rectangle by rectangle, a
    /// window shaped like the Office Assistant (a rectangle a row) cost a
    /// hung program's window behind it a quarter of a second at each of
    /// the server's paintings, with the PM lock held.
    pub fn subtract_region(&mut self, o: &Region) {
        if self.rects.is_empty() || o.rects.is_empty() {
            return;
        }
        if *self == *o {
            self.rects.clear();
        } else if self.rects.len().min(o.rects.len()) < 4 || self.rects.len().max(o.rects.len()) < MANY {
            o.rects.iter().for_each(|r| self.subtract(r));
        } else {
            let (a, b) = (gpi::region::Region::from_rects(&self.rects), gpi::region::Region::from_rects(&o.rects));
            self.rects = a.combine(&b, gpi::region::Op::Diff).rects();
        }
    }

    /// Keep only the parts inside `r`.
    pub fn intersect(&mut self, r: &Rect) {
        self.rects = self.rects.iter().map(|x| x.intersect(r)).filter(|x| !x.is_empty()).collect();
    }

    /// Add `r` (kept non-overlapping).
    pub fn add(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let mut pieces = alloc::vec![r];
        for x in &self.rects {
            let mut next = Vec::new();
            for p in &pieces {
                p.subtract(x, &mut next);
            }
            pieces = next.into_iter().filter(|p| !p.is_empty()).collect();
        }
        let split = pieces.len() > 1;
        self.rects.extend(pieces);
        if split && self.rects.len() >= MANY {
            self.rects = gpi::region::Region::from_rects(&self.rects).rects();
        }
    }

    pub fn offset(&mut self, dx: i32, dy: i32) {
        for r in self.rects.iter_mut() {
            *r = r.offset(dx, dy);
        }
    }

    /// Smallest rectangle containing the region.
    pub fn bounds(&self) -> Rect {
        let mut it = self.rects.iter();
        let Some(&first) = it.next() else { return Rect::default() };
        it.fold(first, |a, r| Rect::new(a.left.min(r.left), a.bottom.min(r.bottom), a.right.max(r.right), a.top.max(r.top)))
    }

    pub fn area(&self) -> i64 {
        self.rects.iter().map(|r| r.width() as i64 * r.height() as i64).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtract_hole() {
        let mut g = Region::from_rect(Rect::new(0, 0, 10, 10));
        g.subtract(&Rect::new(2, 2, 4, 4));
        assert_eq!(g.area(), 96);
        assert!(g.rects.iter().all(|r| r.intersect(&Rect::new(2, 2, 4, 4)).is_empty()));
    }

    /// A shape of a rectangle a row, as the Office Assistant's.
    fn rows(x: i32) -> Region {
        Region::from_disjoint((0..100).map(|y| Rect::new(x + y % 7, y, x + 60 + y % 11, y + 1)).collect())
    }

    #[test]
    fn subtract_shapes() {
        let mut g = Region::from_rect(Rect::new(0, 0, 200, 200));
        g.subtract_region(&rows(20));
        assert_eq!(g.area(), 40000 - rows(20).area());
        let mut both = rows(20);
        both.subtract_region(&g);
        assert_eq!(both, rows(20));
        g.subtract_region(&rows(50));
        let mut slow = Region::from_rect(Rect::new(0, 0, 200, 200));
        rows(20).rects.iter().chain(&rows(50).rects).for_each(|r| slow.subtract(r));
        assert_eq!(g.area(), slow.area());
        slow.subtract_region(&g);
        assert!(slow.is_empty());
    }

    #[test]
    fn add_merges() {
        let mut g = Region::from_rect(Rect::new(0, 0, 200, 200));
        g.subtract_region(&rows(20));
        g.add(Rect::new(10, 0, 100, 100));
        assert_eq!(g.area(), 40000);
        assert_eq!(g.rects.len(), 1);
    }

    #[test]
    fn add_overlapping() {
        let mut g = Region::from_rect(Rect::new(0, 0, 10, 10));
        g.add(Rect::new(5, 5, 15, 15));
        assert_eq!(g.area(), 175);
        assert_eq!(g.bounds(), Rect::new(0, 0, 15, 15));
    }
}
