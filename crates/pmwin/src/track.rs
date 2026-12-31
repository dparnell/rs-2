//! Moving and sizing a frame: the rectangle for how far the pointer (or
//! the arrow keys) went, within what WM_QUERYTRACKINFO's TRACKINFO allows
//! (IBM's InitTrackRect and CalcTrackRect).

use gpi::Rect;

/// The edges that move; none of them: the whole rectangle does.
pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;
pub const BOTTOM: u8 = 4;
pub const TOP: u8 = 8;

/// What a TRACKINFO asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub min: (i32, i32),
    pub max: (i32, i32),
    /// The boundary (rclBoundary); the edges a rectangle begins outside
    /// of it are free when it is sized.
    pub bound: Option<Rect>,
    /// TF_GRID: moves by multiples of these only.
    pub grid: Option<(i32, i32)>,
}

impl Limits {
    pub const NONE: Limits = Limits { min: (1, 1), max: (0x7fff, 0x7fff), bound: None, grid: None };

    /// The boundary when the rectangle need not stay inside (no
    /// TF_ALLINBOUNDARY): as much as its border's width does.
    pub fn partly(bound: Rect, size: (i32, i32), border: (i32, i32)) -> Rect {
        let (x, y) = ((size.0 - border.0).max(0), (size.1 - border.1).max(0));
        Rect::new(bound.left - x, bound.bottom - y, bound.right + x, bound.top + y)
    }
}

/// How far to go to have `lo..hi` inside `min..max` (the low side first).
fn inside(lo: i32, hi: i32, min: i32, max: i32) -> i32 {
    if lo < min {
        min - lo
    } else if hi > max {
        (max - hi).max(min - lo)
    } else {
        0
    }
}

/// `from` moved, or with some edges moved, by (dx, dy).
pub fn step(from: Rect, edges: u8, (mut dx, mut dy): (i32, i32), l: &Limits) -> Rect {
    if let Some((gx, gy)) = l.grid {
        dx -= dx % gx.max(1);
        dy -= dy % gy.max(1);
    }
    let mut r = from;
    if edges & 0xf == 0 {
        if let Some(b) = l.bound {
            dx += inside(from.left + dx, from.right + dx, b.left, b.right);
            dy += inside(from.bottom + dy, from.top + dy, b.bottom, b.top);
        }
        return Rect::new(r.left + dx, r.bottom + dy, r.right + dx, r.top + dy);
    }
    let b = l.bound.unwrap_or(Rect::new(i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2));
    let size = |v: i32, min: i32, max: i32| v.clamp(min.max(1), max.max(min).max(1));
    if edges & LEFT != 0 {
        let x = (from.left + dx).max(b.left.min(from.left));
        r.left = from.right - size(from.right - x, l.min.0, l.max.0);
    } else if edges & RIGHT != 0 {
        let x = (from.right + dx).min(b.right.max(from.right));
        r.right = from.left + size(x - from.left, l.min.0, l.max.0);
    }
    if edges & BOTTOM != 0 {
        let y = (from.bottom + dy).max(b.bottom.min(from.bottom));
        r.bottom = from.top - size(from.top - y, l.min.1, l.max.1);
    } else if edges & TOP != 0 {
        let y = (from.top + dy).min(b.top.max(from.top));
        r.top = from.bottom + size(y - from.bottom, l.min.1, l.max.1);
    }
    r
}

/// WM_TRACKFRAME's TF_LEFT 1, TF_TOP 2, TF_RIGHT 4, TF_BOTTOM 8 (all of
/// them: TF_MOVE) for some edges, and back.
pub fn tf_flags(e: u8) -> u32 {
    if e & 0xf == 0 { 0xf } else { (e & 1 | e >> 2 & 2 | e << 1 & 4 | e << 1 & 8) as u32 }
}

pub fn tf_edges(tf: u32) -> u8 {
    let tf = tf as u8 & 0xf;
    if tf == 0xf { 0 } else { tf & 1 | (tf & 2) << 2 | (tf & 4) >> 1 | (tf & 8) >> 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = Rect::new(100, 100, 300, 250);

    #[test]
    fn flags() {
        assert_eq!((tf_flags(LEFT), tf_flags(RIGHT), tf_flags(TOP), tf_flags(BOTTOM), tf_flags(0)), (1, 4, 2, 8, 15));
        for e in [0, 1, 2, 4, 8, 5, 6, 9, 10] {
            assert_eq!(tf_edges(tf_flags(e)), e);
        }
    }

    #[test]
    fn sizes() {
        let l = Limits { min: (80, 60), max: (400, 300), ..Limits::NONE };
        assert_eq!(step(R, RIGHT, (50, 9), &l), Rect::new(100, 100, 350, 250));
        assert_eq!(step(R, RIGHT, (-500, 0), &l), Rect::new(100, 100, 180, 250));
        assert_eq!(step(R, LEFT | TOP, (500, 500), &l), Rect::new(220, 100, 300, 400));
        assert_eq!(step(R, BOTTOM, (0, 500), &l), Rect::new(100, 190, 300, 250));
        // Never turned over, whatever the limits.
        assert_eq!(step(R, RIGHT, (-500, 0), &Limits { min: (0, 0), max: (0, 0), ..l }).width(), 1);
    }

    #[test]
    fn boundaries() {
        let b = Rect::new(0, 0, 400, 400);
        let l = Limits { bound: Some(b), ..Limits::NONE };
        assert_eq!(step(R, 0, (500, -500), &l), Rect::new(200, 0, 400, 150));
        assert_eq!(step(R, RIGHT, (500, 0), &l).right, 400);
        // An edge outside stays free to be there.
        let out = Rect::new(300, 100, 500, 200);
        assert_eq!(step(out, RIGHT, (10, 0), &l).right, 500);
        let p = Limits { bound: Some(Limits::partly(b, (200, 150), (4, 4))), ..l };
        assert_eq!(step(R, 0, (500, 0), &p).left, 396);
        // One too big for its boundary keeps its low side in.
        assert_eq!(step(Rect::new(0, 0, 900, 10), 0, (-50, 0), &l).left, 0);
    }

    #[test]
    fn grid() {
        let l = Limits { grid: Some((8, 10)), ..Limits::NONE };
        assert_eq!(step(R, 0, (15, -19), &l), Rect::new(108, 90, 308, 240));
    }
}
