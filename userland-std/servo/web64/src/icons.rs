//! The toolbar buttons' pictures, drawn pixel by pixel (smoothed) from
//! strokes with round ends, arcs, boxes and triangles. No PM calls here.

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Stop,
    Home,
    Menu,
    /// The page is no bookmark, or is one.
    Star,
    StarFull,
    Bookmarks,
    /// A camera is on.
    Camera,
}

/// The toolbar's colour.
pub const BAR: u32 = 0xffffff;

/// A picture of `w` by `h` pixels, rows from the bottom, 3 bytes (blue,
/// green, red) a pixel, rows padded to 4 bytes.
pub fn render(w: i32, h: i32, icon: Icon, back: Option<u32>, ink: u32) -> Vec<u8> {
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    let stride = (w * 3).div_ceil(4) * 4;
    let mut px = vec![0u8; stride * h];
    // The icon's drawing is on a 20 by 20 grid in the middle.
    let size = (w.min(h) as f32 - 8.0).clamp(10.0, 20.0);
    let scale = size / 20.0;
    let (ox, oy) = ((w as f32 - size) / 2.0, (h as f32 - size) / 2.0);
    let shape = Shape::of(icon);
    // The rounded field behind the icon, under the mouse.
    let radius = 6.0;
    for y in 0..h {
        // (From the top.)
        let row = &mut px[(h - 1 - y) * stride..];
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut c = BAR;
            if let Some(b) = back {
                let a = rounded_box(fx, fy, 1.0, 1.0, w as f32 - 1.0, h as f32 - 1.0, radius);
                c = mix(c, b, a);
            }
            let a = shape.cover((fx - ox) / scale, (fy - oy) / scale, 1.0 / scale);
            c = mix(c, ink, a);
            row[x * 3] = c as u8;
            row[x * 3 + 1] = (c >> 8) as u8;
            row[x * 3 + 2] = (c >> 16) as u8;
        }
    }
    px
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let ch = |s: u32| {
        let (x, y) = ((a >> s) & 255, (b >> s) & 255);
        ((x as f32 + (y as f32 - x as f32) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// How much of the pixel at (x, y) a box with round corners covers.
fn rounded_box(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    (r + 0.5 - d).clamp(0.0, 1.0)
}

/// An icon: strokes (from, to, width) with round ends, arcs and triangles.
struct Shape {
    lines: Vec<((f32, f32), (f32, f32))>,
    /// Centre, radius, from and to (radians, clockwise from the right, y
    /// down).
    arcs: Vec<((f32, f32), f32, f32, f32)>,
    triangles: Vec<[(f32, f32); 3]>,
    boxes: Vec<(f32, f32, f32, f32)>,
    width: f32,
}

impl Shape {
    fn of(icon: Icon) -> Shape {
        let mut s = Shape { lines: Vec::new(), arcs: Vec::new(), triangles: Vec::new(), boxes: Vec::new(), width: 2.2 };
        match icon {
            Icon::Back => {
                s.lines = vec![((4.0, 10.0), (16.0, 10.0)), ((4.0, 10.0), (9.5, 4.5)), ((4.0, 10.0), (9.5, 15.5))];
            }
            Icon::Forward => {
                s.lines = vec![((4.0, 10.0), (16.0, 10.0)), ((16.0, 10.0), (10.5, 4.5)), ((16.0, 10.0), (10.5, 15.5))];
            }
            Icon::Reload => {
                use std::f32::consts::PI;
                // Nearly round, open at the top right, with an arrow head at
                // the top pointing on round.
                let (c, r, from, to) = ((10.0, 10.5), 6.5, -PI * 0.2, PI * 1.5);
                s.arcs = vec![(c, r, from, to - 0.25)];
                let (ex, ey) = (c.0 + r * to.cos(), c.1 + r * to.sin());
                let (tx, ty) = (-to.sin(), to.cos());
                let (nx, ny) = (-ty, tx);
                let (bx, by) = (ex - tx * 1.2, ey - ty * 1.2);
                s.triangles = vec![[(ex + tx * 3.6, ey + ty * 3.6), (bx + nx * 3.4, by + ny * 3.4), (bx - nx * 3.4, by - ny * 3.4)]];
            }
            Icon::Stop => {
                s.lines = vec![((5.0, 5.0), (15.0, 15.0)), ((15.0, 5.0), (5.0, 15.0))];
            }
            Icon::Home => {
                s.width = 2.0;
                s.lines = vec![
                    ((2.5, 10.0), (10.0, 3.0)),
                    ((10.0, 3.0), (17.5, 10.0)),
                    ((5.0, 8.5), (5.0, 17.0)),
                    ((15.0, 8.5), (15.0, 17.0)),
                    ((5.0, 17.0), (15.0, 17.0)),
                ];
                s.boxes = vec![(8.5, 12.0, 11.5, 17.0)];
            }
            Icon::Star | Icon::StarFull => {
                s.width = 1.7;
                let point = |i: i32| {
                    let r = if i % 2 == 0 { 8.6 } else { 3.7 };
                    let a = i as f32 * std::f32::consts::PI / 5.0;
                    (10.0 + r * a.sin(), 10.6 - r * a.cos())
                };
                s.lines = (0..10).map(|i| (point(i), point(i + 1))).collect();
                if icon == Icon::StarFull {
                    s.triangles = (0..10).map(|i| [(10.0, 10.6), point(i), point(i + 1)]).collect();
                }
            }
            Icon::Bookmarks => {
                s.width = 2.0;
                let p = [(5.5, 3.0), (14.5, 3.0), (14.5, 17.0), (10.0, 12.8), (5.5, 17.0), (5.5, 3.0)];
                s.lines = p.windows(2).map(|w| (w[0], w[1])).collect();
            }
            Icon::Camera => {
                s.width = 1.0;
                s.boxes = vec![(2.0, 5.5, 13.0, 14.5)];
                s.triangles = vec![[(12.0, 10.0), (18.5, 5.0), (18.5, 15.0)]];
            }
            Icon::Menu => {
                s.lines = vec![((4.0, 5.0), (16.0, 5.0)), ((4.0, 10.0), (16.0, 10.0)), ((4.0, 15.0), (16.0, 15.0))];
            }
        }
        s
    }

    /// How much of a pixel at (x, y), `px` units wide, the icon covers.
    fn cover(&self, x: f32, y: f32, px: f32) -> f32 {
        let r = self.width / 2.0;
        let edge = |d: f32| ((r - d) / px + 0.5).clamp(0.0, 1.0);
        let mut a: f32 = 0.0;
        for &(p, q) in &self.lines {
            a = a.max(edge(segment_distance(x, y, p, q)));
        }
        for &((cx, cy), rad, from, to) in &self.arcs {
            let (dx, dy) = (x - cx, y - cy);
            let mut ang = dy.atan2(dx);
            while ang < from {
                ang += std::f32::consts::TAU;
            }
            let d = if ang <= to {
                ((dx * dx + dy * dy).sqrt() - rad).abs()
            } else {
                // Round ends.
                let end = |t: f32| ((x - cx - rad * t.cos()).powi(2) + (y - cy - rad * t.sin()).powi(2)).sqrt();
                end(from).min(end(to))
            };
            a = a.max(edge(d));
        }
        if a >= 1.0 {
            return 1.0;
        }
        // Filled parts, by samples.
        if !self.triangles.is_empty() || !self.boxes.is_empty() {
            let n = 4;
            let mut hit = 0;
            for i in 0..n {
                for j in 0..n {
                    let sx = x + px * ((i as f32 + 0.5) / n as f32 - 0.5);
                    let sy = y + px * ((j as f32 + 0.5) / n as f32 - 0.5);
                    if self.triangles.iter().any(|t| in_triangle(sx, sy, t)) || self.boxes.iter().any(|&(x0, y0, x1, y1)| sx >= x0 && sx < x1 && sy >= y0 && sy < y1) {
                        hit += 1;
                    }
                }
            }
            a = a.max(hit as f32 / (n * n) as f32);
        }
        a
    }
}

fn segment_distance(x: f32, y: f32, p: (f32, f32), q: (f32, f32)) -> f32 {
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { (((x - p.0) * dx + (y - p.1) * dy) / len).clamp(0.0, 1.0) };
    ((x - p.0 - t * dx).powi(2) + (y - p.1 - t * dy).powi(2)).sqrt()
}

fn in_triangle(x: f32, y: f32, t: &[(f32, f32); 3]) -> bool {
    let side = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
    let (d1, d2, d3) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}
