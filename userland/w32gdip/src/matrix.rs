//! Matrix.

use crate::*;

pub fn of(m: &[f32]) -> Matrix {
    Matrix([m[0] as f64, m[1] as f64, m[2] as f64, m[3] as f64, m[4] as f64, m[5] as f64])
}

/// MatrixOrder: 0 the new one first, 1 last.
pub fn join(m: &mut Matrix, o: &Matrix, order: u32) -> Status {
    match order {
        0 => *m = o.then(m),
        1 => *m = m.then(o),
        _ => return INVALID,
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMatrix(o: *mut *mut Matrix) -> Status {
    give(o, gdip::geom::IDENTITY)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMatrix2(a: f32, b: f32, c: f32, d: f32, x: f32, y: f32, o: *mut *mut Matrix) -> Status {
    give(o, of(&[a, b, c, d, x, y]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMatrix3(r: *const RectF, p: *const PointF, o: *mut *mut Matrix) -> Status {
    let (Some(r), Some(p)) = (unsafe { r.as_ref() }, pts(p, 3)) else { return INVALID };
    match Matrix::rect_to(rectf(r), &[p[0], p[1], p[2]]) {
        Some(m) => give(o, m),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneMatrix(m: *mut Matrix, o: *mut *mut Matrix) -> Status {
    give(o, *get!(m))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteMatrix(m: *mut Matrix) -> Status {
    free(m)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetMatrixElements(m: *mut Matrix, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) -> Status {
    *get!(m) = of(&[a, b, c, d, x, y]);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMatrixElements(m: *mut Matrix, o: *mut f32) -> Status {
    let m = get!(m);
    let Some(o) = many_mut(o, 6) else { return INVALID };
    (0..6).for_each(|i| o[i] = m.0[i] as f32);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMultiplyMatrix(m: *mut Matrix, o: *mut Matrix, order: u32) -> Status {
    let o = *get!(o);
    join(get!(m), &o, order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateMatrix(m: *mut Matrix, x: f32, y: f32, order: u32) -> Status {
    join(get!(m), &Matrix::translation(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipScaleMatrix(m: *mut Matrix, x: f32, y: f32, order: u32) -> Status {
    join(get!(m), &Matrix::scaling(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRotateMatrix(m: *mut Matrix, a: f32, order: u32) -> Status {
    join(get!(m), &Matrix::rotation(a as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipShearMatrix(m: *mut Matrix, x: f32, y: f32, order: u32) -> Status {
    join(get!(m), &Matrix::shearing(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipInvertMatrix(m: *mut Matrix) -> Status {
    let m = get!(m);
    match m.inverse() {
        Some(i) => {
            *m = i;
            OK
        }
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformMatrixPoints(m: *mut Matrix, p: *mut PointF, n: i32) -> Status {
    let (m, Some(p)) = (get!(m), many_mut(p, n)) else { return INVALID };
    p.iter_mut().for_each(|p| *p = ptf(m.at(pt(p))));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipVectorTransformMatrixPoints(m: *mut Matrix, p: *mut PointF, n: i32) -> Status {
    let (m, Some(p)) = (get!(m), many_mut(p, n)) else { return INVALID };
    p.iter_mut().for_each(|p| *p = ptf(m.vector(pt(p))));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsMatrixInvertible(m: *mut Matrix, o: *mut i32) -> Status {
    put(o, get!(m).inverse().is_some() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsMatrixIdentity(m: *mut Matrix, o: *mut i32) -> Status {
    put(o, get!(m).is_identity() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsMatrixEqual(m: *mut Matrix, n: *mut Matrix, o: *mut i32) -> Status {
    put(o, (get!(m) == get!(n)) as i32)
}
