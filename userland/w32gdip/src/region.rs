//! Region.

use gdip::raster::Box;
use gdip::region::{self as area, Region};

use crate::graphics::Graphics;
use crate::path::Path;
use crate::*;

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegion(o: *mut *mut Region) -> Status {
    give(o, Region::Infinite)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegionRect(r: *const RectF, o: *mut *mut Region) -> Status {
    let Some(r) = (unsafe { r.as_ref() }) else { return INVALID };
    give(o, Region::Rect(rectf(r)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegionPath(p: *mut Path, o: *mut *mut Region) -> Status {
    give(o, Region::Path(get!(p).clone()))
}

/// A region of rectangles.
pub fn of_rects(v: &[[i32; 4]]) -> Region {
    let one = |r: &[i32; 4]| R::new(r[0] as f64, r[1] as f64, (r[2] - r[0]) as f64, (r[3] - r[1]) as f64);
    match v {
        [] => Region::Empty,
        [r] => Region::Rect(one(r)),
        _ => {
            let mut p = Path::default();
            v.iter().for_each(|r| p.rect(one(r)));
            p.winding = true;
            Region::Path(p)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegionHrgn(h: u32, o: *mut *mut Region) -> Status {
    match win::rgn_rects(h) {
        Some(v) => give(o, of_rects(&v)),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneRegion(r: *mut Region, o: *mut *mut Region) -> Status {
    give(o, get!(r).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteRegion(r: *mut Region) -> Status {
    free(r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetInfinite(r: *mut Region) -> Status {
    *get!(r) = Region::Infinite;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetEmpty(r: *mut Region) -> Status {
    *get!(r) = Region::Empty;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCombineRegionRect(r: *mut Region, b: *const RectF, mode: u32) -> Status {
    let Some(b) = (unsafe { b.as_ref() }) else { return INVALID };
    get!(r).combine(Region::Rect(rectf(b)), mode);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCombineRegionPath(r: *mut Region, p: *mut Path, mode: u32) -> Status {
    let p = get!(p).clone();
    get!(r).combine(Region::Path(p), mode);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCombineRegionRegion(r: *mut Region, o: *mut Region, mode: u32) -> Status {
    let o = get!(o).clone();
    get!(r).combine(o, mode);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateRegion(r: *mut Region, x: f32, y: f32) -> Status {
    get!(r).transform(&Matrix::translation(x as f64, y as f64));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformRegion(r: *mut Region, m: *mut Matrix) -> Status {
    let m = *get!(m);
    get!(r).transform(&m);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionBounds(r: *mut Region, g: *mut Graphics, o: *mut RectF) -> Status {
    let _ = get!(g);
    put(o, to_rectf(get!(r).bounds(&gdip::geom::IDENTITY).unwrap_or(INFINITE)))
}

/// What GDI+ says an endless region's rectangle is.
pub const INFINITE: R = R { x: -4194304.0, y: -4194304.0, w: 8388608.0, h: 8388608.0 };

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionHRgn(r: *mut Region, g: *mut Graphics, o: *mut usize) -> Status {
    let r = get!(r);
    if matches!(r, Region::Infinite) {
        return put(o, 0);
    }
    let m = match unsafe { g.as_ref() } {
        Some(g) => g.device(),
        None => gdip::geom::IDENTITY,
    };
    put(o, handle(win::make_rgn(&area::rects(&r.pixels(&m)))))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsEmptyRegion(r: *mut Region, g: *mut Graphics, o: *mut i32) -> Status {
    let m = get!(g).device();
    put(o, get!(r).pixels(&m).is_empty() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsInfiniteRegion(r: *mut Region, _g: *mut Graphics, o: *mut i32) -> Status {
    put(o, matches!(get!(r), Region::Infinite) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsEqualRegion(a: *mut Region, b: *mut Region, g: *mut Graphics, o: *mut i32) -> Status {
    let m = get!(g).device();
    put(o, (get!(a).pixels(&m) == get!(b).pixels(&m)) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRegionPoint(r: *mut Region, x: f32, y: f32, g: *mut Graphics, o: *mut i32) -> Status {
    GdipIsVisibleRegionRect(r, x, y, 0.01, 0.01, g, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRegionRect(r: *mut Region, x: f32, y: f32, w: f32, h: f32, g: *mut Graphics, o: *mut i32) -> Status {
    let m = unsafe { g.as_ref() }.map_or(gdip::geom::IDENTITY, |g| g.device());
    let px = get!(r).pixels(&m);
    let b = R::around(rect(x, y, w, h).corners().map(|p| m.at(p))).unwrap_or_default();
    put(o, touches(&area::rects(&px), b) as i32)
}

/// Whether some of the pixels are in `b`.
pub fn touches(v: &[Box], b: R) -> bool {
    let f = |v: f64| libm::floor(v + 1e-6) as i32;
    let (x0, y0) = (f(b.x), f(b.y));
    let q = Box::new(x0, y0, (libm::ceil(b.x + b.w - 1e-6) as i32).max(x0 + 1), (libm::ceil(b.y + b.h - 1e-6) as i32).max(y0 + 1));
    v.iter().any(|r| !r.and(&q).empty())
}

fn scans(r: &Region, m: *mut Matrix) -> Vec<Box> {
    let m = unsafe { m.as_ref() }.copied().unwrap_or(gdip::geom::IDENTITY);
    area::rects(&r.pixels(&m))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionScansCount(r: *mut Region, n: *mut u32, m: *mut Matrix) -> Status {
    put(n, scans(get!(r), m).len() as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionScans(r: *mut Region, o: *mut RectF, n: *mut i32, m: *mut Matrix) -> Status {
    let v = scans(get!(r), m);
    if !o.is_null() {
        for (i, b) in v.iter().enumerate() {
            unsafe { o.add(i).write_unaligned(RectF { x: b.x0 as f32, y: b.y0 as f32, w: (b.x1 - b.x0) as f32, h: (b.y1 - b.y0) as f32 }) };
        }
    }
    put(n, v.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionScansI(r: *mut Region, o: *mut RectI, n: *mut i32, m: *mut Matrix) -> Status {
    let v = scans(get!(r), m);
    if !o.is_null() {
        for (i, b) in v.iter().enumerate() {
            unsafe { o.add(i).write_unaligned(RectI { x: b.x0, y: b.y0, w: b.x1 - b.x0, h: b.y1 - b.y0 }) };
        }
    }
    put(n, v.len() as i32)
}

// ---- RegionData: GDI+'s own form: a header, then the tree ----

const RECTS: u32 = 0x1000_0000;
const PATH: u32 = 0x1000_0001;
const EMPTY: u32 = 0x1000_0002;
const INFINITE_DATA: u32 = 0x1000_0003;
const MAGIC: u32 = 0xdbc0_1002;

fn data(r: &Region, v: &mut Vec<u32>) {
    let f = |x: f64| (x as f32).to_bits();
    match r {
        Region::Empty => v.push(EMPTY),
        Region::Infinite => v.push(INFINITE_DATA),
        Region::Rect(r) => v.extend([RECTS, f(r.x), f(r.y), f(r.w), f(r.h)]),
        Region::Path(p) => {
            let n = p.pts.len();
            v.extend([PATH, 12 + n as u32 * 8 + (n as u32).div_ceil(4) * 4, MAGIC, n as u32, (p.winding as u32) << 1]);
            p.pts.iter().for_each(|p| v.extend([f(p.0), f(p.1)]));
            for c in p.types.chunks(4) {
                let mut b = [0u8; 4];
                b[..c.len()].copy_from_slice(c);
                v.push(u32::from_le_bytes(b));
            }
        }
        Region::Mix(m, a, b) => {
            v.push(*m);
            data(a, v);
            data(b, v);
        }
    }
}

fn parse(v: &mut core::slice::Iter<u32>, deep: u32) -> Option<Region> {
    let f = |x: u32| f32::from_bits(x) as f64;
    Some(match *v.next()? {
        EMPTY => Region::Empty,
        INFINITE_DATA => Region::Infinite,
        RECTS => Region::Rect(R::new(f(*v.next()?), f(*v.next()?), f(*v.next()?), f(*v.next()?))),
        PATH => {
            v.next()?;
            v.next()?;
            let n = *v.next()? as usize;
            let mut p = Path { winding: v.next()? & 2 != 0, ..Default::default() };
            for _ in 0..n {
                p.pts.push((f(*v.next()?), f(*v.next()?)));
            }
            while p.types.len() < n {
                p.types.extend(v.next()?.to_le_bytes());
            }
            p.types.truncate(n);
            Region::Path(p)
        }
        m @ 1..=5 if deep < 1000 => Region::Mix(m, alloc::boxed::Box::new(parse(v, deep + 1)?), alloc::boxed::Box::new(parse(v, deep + 1)?)),
        _ => return None,
    })
}

fn nodes(r: &Region) -> u32 {
    match r {
        Region::Mix(_, a, b) => 2 + nodes(a) + nodes(b),
        _ => 0,
    }
}

fn whole(r: &Region) -> Vec<u32> {
    let mut v = alloc::vec![0, 0, MAGIC, nodes(r)];
    data(r, &mut v);
    v[0] = v.len() as u32 * 4 - 8;
    v
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionDataSize(r: *mut Region, n: *mut u32) -> Status {
    put(n, whole(get!(r)).len() as u32 * 4)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionData(r: *mut Region, buf: *mut u32, size: u32, n: *mut u32) -> Status {
    let v = whole(get!(r));
    if buf.is_null() {
        return INVALID;
    }
    if (size as usize) < v.len() * 4 {
        return SMALL_BUFFER;
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr() as *const u8, buf as *mut u8, v.len() * 4) };
    if !n.is_null() {
        put(n, v.len() as u32 * 4);
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegionRgnData(p: *const u8, n: i32, o: *mut *mut Region) -> Status {
    let Some(b) = many(p, n) else { return INVALID };
    let v: Vec<u32> = b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if v.first() == Some(&32) {
        // GDI's.
        return give(o, of_rects(&win::rgn_data(&v)));
    }
    match v.get(4..).and_then(|v| parse(&mut v.iter(), 0)) {
        Some(r) => give(o, r),
        None => INVALID,
    }
}
