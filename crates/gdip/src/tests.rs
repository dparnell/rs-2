use crate::blend::{self, Kept};
use crate::geom::*;
use crate::paint::*;
use crate::raster::{self, Box};
use crate::region::*;
use crate::stroke::{self, *};
use std::vec;
use std::vec::Vec;

fn area(f: &[Figure], winding: bool) -> f64 {
    let mut n = 0u64;
    raster::fill(f, winding, true, Box::new(0, 0, 400, 400), &mut |_, _, c| n += c.iter().map(|&c| c as u64).sum::<u64>());
    n as f64 / 255.0
}

#[test]
fn shapes() {
    let mut p = Path::default();
    p.ellipse(R::new(50.0, 50.0, 200.0, 100.0));
    assert_eq!(p.pts.len(), 13);
    let a = area(&p.flatten(&IDENTITY, 0.05), false);
    assert!((a - core::f64::consts::PI * 100.0 * 50.0).abs() < 20.0, "{a}");
    // A ring by the rule of crossings, a disc by winding.
    let mut p = Path::default();
    p.rect(R::new(10.0, 10.0, 100.0, 100.0));
    p.rect(R::new(20.0, 20.0, 80.0, 80.0));
    let f = p.flatten(&IDENTITY, 0.1);
    assert!((area(&f, false) - 3600.0).abs() < 1.0);
    assert!((area(&f, true) - 10000.0).abs() < 1.0);
    // Half pixels.
    let mut p = Path::default();
    p.rect(R::new(1.5, 1.5, 2.0, 2.0));
    let mut rows = Vec::new();
    raster::fill(&p.flatten(&IDENTITY, 0.1), false, true, Box::new(0, 0, 9, 9), &mut |y, x, c| rows.push((y, x, c.to_vec())));
    assert_eq!(rows, [(1, 1, vec![64, 128, 64]), (2, 1, vec![128, 255, 128]), (3, 1, vec![64, 128, 64])]);
    // Seen angles on an ellipse.
    let a = arc(R::new(0.0, 0.0, 200.0, 100.0), 45.0, 10.0);
    assert!((a[0].0 - 100.0 - (a[0].1 - 50.0)).abs() < 1e-6, "{a:?}");
}

#[test]
fn strokes() {
    let mut p = Path::default();
    p.lines(&[(20.0, 20.0), (120.0, 20.0), (120.0, 120.0)]);
    let f = p.flatten(&IDENTITY, 0.1);
    let w = |s: &Style| area(&stroke::widen(&f, s, 0.05), true);
    let s = Style { width: 10.0, ..Default::default() };
    assert!((w(&s) - 2000.0).abs() < 2.0, "{}", w(&s));
    assert!((w(&Style { join: Join::Bevel, ..s.clone() }) - 1987.5).abs() < 2.0);
    assert!((w(&Style { start: Cap::Square, end: Cap::Square, ..s.clone() }) - 2100.0).abs() < 2.0);
    let round = w(&Style { start: Cap::Round, end: Cap::Round, ..s.clone() });
    assert!((round - 2000.0 - 78.5).abs() < 2.0, "{round}");
    assert!((w(&Style { dash: vec![2.0, 1.0], ..s.clone() }) - 1400.0).abs() < 60.0);
    assert!((w(&Style { compound: vec![0.0, 0.2, 0.8, 1.0], ..s.clone() }) - 800.0).abs() < 5.0);
    // A closed one, either way round.
    for rev in [false, true] {
        let mut p = Path::default();
        p.rect(R::new(50.0, 50.0, 100.0, 100.0));
        if rev {
            p.reverse();
        }
        let a = area(&stroke::widen(&p.flatten(&IDENTITY, 0.1), &s, 0.05), true);
        assert!((a - (110.0 * 110.0 - 90.0 * 90.0)).abs() < 2.0, "{a}");
    }
    // Arrows.
    let mut l = Path::default();
    l.lines(&[(50.0, 200.0), (250.0, 200.0)]);
    let a = area(&stroke::widen(&l.flatten(&IDENTITY, 0.1), &Style { end: Cap::Anchor(0x14), ..s }, 0.05), true);
    assert!(a > 1990.0 && a < 2100.0, "{a}");
    let mut n = Vec::new();
    raster::thin((1.0, 1.0), (4.0, 1.0), Box::new(0, 0, 9, 9), &mut |x, y| n.push((x, y)));
    assert_eq!(n, [(1, 1), (2, 1), (3, 1), (4, 1)]);
}

#[test]
fn regions() {
    let mut r = Region::Infinite;
    r.combine(Region::Rect(R::new(0.0, 0.0, 100.0, 100.0)), INTERSECT);
    r.combine(Region::Rect(R::new(50.0, 0.0, 100.0, 100.0)), XOR);
    assert_eq!(r.pixels(&IDENTITY).area(), 10000);
    r.combine(Region::Rect(R::new(0.0, 0.0, 10.0, 10.0)), EXCLUDE);
    assert_eq!(r.pixels(&IDENTITY).area(), 9900);
    assert_eq!(r.bounds(&IDENTITY), Some(R::new(0.0, 0.0, 150.0, 100.0)));
    r.transform(&Matrix::rotation(90.0));
    assert_eq!(r.pixels(&IDENTITY).area(), 9900);
    let mut p = Path::default();
    p.ellipse(R::new(0.0, 0.0, 100.0, 100.0));
    let a = Region::Path(p).pixels(&IDENTITY).area();
    assert!((a - 7854).abs() < 20, "{a}");
}

#[test]
fn paints() {
    // Black to white, 0..10.
    let p = Paint::Line { k: [0.1, 0.0, 0.0], flip: false, colors: blended(0xff000000, 0xffffffff, &factors(&[], &[])) };
    let mut o = [0u32; 10];
    p.row(0, 0, &mut o);
    assert_eq!((o[0] & 255, o[9] & 255), (13, 242));
    // A picture twice as large, by the nearest pixel.
    let pix = Pix { w: 2, h: 1, data: vec![0xff0000ff, 0xff00ff00] };
    let i = |mix, wrap| Paint::Image { pix: pix.clone().into(), part: (0, 0, 2, 1), wrap, outside: 0, to: Matrix::scaling(0.5, 0.5), mix, inside: false };
    let mut o = [0u32; 6];
    i(Mix::Nearest, TILE).row(0, 0, &mut o);
    assert_eq!(o, [0xff0000ff, 0xff0000ff, 0xff00ff00, 0xff00ff00, 0xff0000ff, 0xff0000ff]);
    i(Mix::Nearest, CLAMP).row(0, 0, &mut o);
    assert_eq!(o[4], 0);
    i(Mix::Nearest, FLIP_X).row(0, 0, &mut o);
    assert_eq!(o[4], 0xff00ff00);
    // Half red over white.
    for (kept, want) in [(Kept::Rgb, 0xffff8080u32), (Kept::Argb, 0xffff8080)] {
        let mut d = [0xffffffffu32];
        blend::row(&mut d, kept, &[blend::mul(0x7fff0000)], &[255], false);
        let off = (0..4).map(|i| (d[0] >> (i * 8) & 255).abs_diff(want >> (i * 8) & 255)).max().unwrap();
        assert!(off <= 1, "{:x}", d[0]);
    }
    let mut d = [0u32];
    blend::row(&mut d, Kept::Argb, &[blend::mul(0x80ff0000)], &[255], false);
    assert_eq!(d[0], 0x80ff0000);
    assert!((0..53).all(|i| hatch(i).is_some()) && hatch(53).is_none());
    let sq = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    let s = Paint::Star { to: IDENTITY, middle: (5.0, 5.0), edge: sq, edge_colors: vec![channels(0xff000000); 4], middle_color: channels(0xffffffff), blend: factors(&[], &[]), colors: None, wrap: CLAMP, tile: R::new(0.0, 0.0, 10.0, 10.0) };
    let mut o = [0u32; 12];
    s.row(5, 0, &mut o);
    assert!(o[0] & 255 < 40 && o[5] & 255 > 220 && o[11] == 0, "{o:x?}");
}
