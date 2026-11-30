//! SAFEARRAYs. The descriptor's bounds are stored in reverse order (the
//! last dimension first), as Windows keeps them; the first index varies
//! fastest in the data. The element type is kept before the descriptor
//! (FADF_HAVEVARTYPE).

use crate::variant::{self, Variant, VT_BSTR, VT_DISPATCH, VT_UNKNOWN, VT_VARIANT};
use crate::{alloc_zeroed, free, realloc, E_INVALIDARG, E_OUTOFMEMORY, S_OK};

#[repr(C)]
pub struct SafeArray {
    pub dims: u16,
    pub features: u16,
    pub elem: u32,
    pub locks: u32,
    pub data: *mut u8,
    // Then `dims` Bound.
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bound {
    pub count: u32,
    pub lower: i32,
}

const FADF_HAVEVARTYPE: u16 = 0x80;
const FADF_BSTR: u16 = 0x100;
const FADF_UNKNOWN: u16 = 0x200;
const FADF_DISPATCH: u16 = 0x400;
const FADF_VARIANT: u16 = 0x800;

const DISP_E_BADINDEX: u32 = 0x8002_000b;
const DISP_E_ARRAYISLOCKED: u32 = 0x8002_000d;
const DISP_E_BADVARTYPE: u32 = 0x8002_0008;
const E_UNEXPECTED: u32 = 0x8000_ffff;
/// FADF_AUTO, FADF_STATIC, FADF_EMBEDDED, FADF_FIXEDSIZE: not a copy's.
const FADF_PLACED: u16 = 0x1 | 0x2 | 0x4 | 0x10;

unsafe fn bounds<'a>(a: *mut SafeArray) -> &'a mut [Bound] {
    unsafe { core::slice::from_raw_parts_mut((a as *mut u8).add(16) as *mut Bound, (*a).dims as usize) }
}

/// The element type: the one kept before the descriptor
/// (FADF_HAVEVARTYPE), else what the features say (a descriptor from
/// SafeArrayAllocDescriptor, as MIDAS makes its data packets), else
/// plain bytes (VT_EMPTY).
unsafe fn vt(a: *const SafeArray) -> u16 {
    let f = unsafe { (*a).features };
    if f & FADF_HAVEVARTYPE != 0 {
        return unsafe { *((a as *const u8).sub(4) as *const u32) as u16 };
    }
    if f & FADF_BSTR != 0 {
        VT_BSTR
    } else if f & FADF_UNKNOWN != 0 {
        VT_UNKNOWN
    } else if f & FADF_DISPATCH != 0 {
        VT_DISPATCH
    } else if f & FADF_VARIANT != 0 {
        VT_VARIANT
    } else {
        0
    }
}

unsafe fn count(a: *mut SafeArray) -> u32 {
    unsafe { bounds(a).iter().fold(1u32, |n, b| n.saturating_mul(b.count)) }
}

/// A descriptor for `dims` dimensions of elements of type `vt` (no data).
unsafe fn descriptor(vt: u16, dims: u32) -> Result<*mut SafeArray, u32> {
    if dims == 0 || dims > 64 {
        return Err(E_INVALIDARG);
    }
    let elem = variant::size_of(vt).ok_or(DISP_E_BADVARTYPE)?;
    let p = alloc_zeroed(4 + 16 + 8 * dims);
    if p.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    unsafe {
        (p as *mut u32).write(vt as u32);
        let a = p.add(4) as *mut SafeArray;
        (*a).dims = dims as u16;
        (*a).elem = elem;
        (*a).features = FADF_HAVEVARTYPE
            | match vt {
                VT_BSTR => FADF_BSTR,
                VT_UNKNOWN => FADF_UNKNOWN,
                VT_DISPATCH => FADF_DISPATCH,
                VT_VARIANT => FADF_VARIANT,
                _ => 0,
            };
        Ok(a)
    }
}

unsafe fn create(vt: u16, given: &[Bound]) -> *mut SafeArray {
    let Ok(a) = (unsafe { descriptor(vt, given.len() as u32) }) else { return core::ptr::null_mut() };
    unsafe {
        for (d, g) in bounds(a).iter_mut().zip(given.iter().rev()) {
            *d = *g;
        }
        let n = count(a).saturating_mul((*a).elem);
        (*a).data = alloc_zeroed(n);
        if (*a).data.is_null() {
            free((a as *mut u8).sub(4));
            return core::ptr::null_mut();
        }
    }
    a
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCreate(vt: u32, dims: u32, b: *const Bound) -> *mut SafeArray {
    if b.is_null() || dims == 0 {
        return core::ptr::null_mut();
    }
    unsafe { create(vt as u16, core::slice::from_raw_parts(b, dims as usize)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCreateVector(vt: u32, lower: i32, n: u32) -> *mut SafeArray {
    unsafe { create(vt as u16, &[Bound { count: n, lower }]) }
}

/// Free what elements `from..to` own.
unsafe fn clear_elements(a: *mut SafeArray, from: u32, to: u32) {
    let t = unsafe { vt(a) };
    let e = unsafe { (*a).elem };
    for i in from..to {
        unsafe { variant::clear_value(t, (*a).data.add((i * e) as usize)) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayDestroy(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return S_OK;
    }
    unsafe {
        if (*a).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        if !(*a).data.is_null() {
            clear_elements(a, 0, count(a));
            free((*a).data);
        }
        free((a as *mut u8).sub(4));
    }
    S_OK
}

/// SafeArrayAllocDescriptor: a descriptor of `dims` dimensions, its
/// element size, features and bounds for the caller to fill in.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayAllocDescriptor(dims: u32, out: *mut *mut SafeArray) -> u32 {
    if out.is_null() || dims == 0 || dims > 64 {
        return E_INVALIDARG;
    }
    // No element type before it (VT_EMPTY): its elements own nothing.
    let p = alloc_zeroed(4 + 16 + 8 * dims);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        let a = p.add(4) as *mut SafeArray;
        (*a).dims = dims as u16;
        *out = a;
    }
    S_OK
}

/// SafeArrayAllocData: the data for a descriptor's bounds and element
/// size.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayAllocData(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let n = count(a).saturating_mul((*a).elem);
        (*a).data = alloc_zeroed(n.max(1));
        if (*a).data.is_null() {
            return E_OUTOFMEMORY;
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayDestroyDescriptor(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return S_OK;
    }
    unsafe {
        if (*a).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        free((a as *mut u8).sub(4));
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayDestroyData(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if (*a).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        if !(*a).data.is_null() {
            clear_elements(a, 0, count(a));
            free((*a).data);
            (*a).data = core::ptr::null_mut();
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetDim(a: *mut SafeArray) -> u32 {
    if a.is_null() { 0 } else { unsafe { (*a).dims as u32 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetElemsize(a: *mut SafeArray) -> u32 {
    if a.is_null() { 0 } else { unsafe { (*a).elem } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetVartype(a: *mut SafeArray, out: *mut u16) -> u32 {
    if a.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = vt(a) };
    S_OK
}

/// Dimension `dim` (from 1, left to right) of the array.
unsafe fn bound<'a>(a: *mut SafeArray, dim: u32) -> Option<&'a mut Bound> {
    if a.is_null() || dim == 0 || dim > unsafe { (*a).dims as u32 } {
        return None;
    }
    let d = unsafe { (*a).dims as u32 };
    unsafe { bounds(a).get_mut((d - dim) as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetLBound(a: *mut SafeArray, dim: u32, out: *mut i32) -> u32 {
    match unsafe { bound(a, dim) } {
        Some(b) if !out.is_null() => {
            unsafe { *out = b.lower };
            S_OK
        }
        _ => DISP_E_BADINDEX,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetUBound(a: *mut SafeArray, dim: u32, out: *mut i32) -> u32 {
    match unsafe { bound(a, dim) } {
        Some(b) if !out.is_null() => {
            unsafe { *out = b.lower.wrapping_add(b.count as i32).wrapping_sub(1) };
            S_OK
        }
        _ => DISP_E_BADINDEX,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayLock(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    unsafe { (*a).locks += 1 };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayUnlock(a: *mut SafeArray) -> u32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    if unsafe { (*a).locks } == 0 {
        return E_UNEXPECTED;
    }
    unsafe { (*a).locks -= 1 };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayAccessData(a: *mut SafeArray, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { SafeArrayLock(a) };
    if r == S_OK {
        unsafe { *out = (*a).data };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayUnaccessData(a: *mut SafeArray) -> u32 {
    unsafe { SafeArrayUnlock(a) }
}

/// The address of the element at `idx` (one index per dimension, left to
/// right).
unsafe fn element(a: *mut SafeArray, idx: *const i32) -> Option<*mut u8> {
    if a.is_null() || idx.is_null() {
        return None;
    }
    let d = unsafe { (*a).dims as usize };
    let b = unsafe { bounds(a) };
    let mut off: u32 = 0;
    let mut mul: u32 = 1;
    for i in 0..d {
        let bd = b[d - 1 - i];
        let x = unsafe { *idx.add(i) }.wrapping_sub(bd.lower);
        if x < 0 || x as u32 >= bd.count {
            return None;
        }
        off += x as u32 * mul;
        mul = mul.saturating_mul(bd.count);
    }
    Some(unsafe { (*a).data.add((off * (*a).elem) as usize) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayPtrOfIndex(a: *mut SafeArray, idx: *const i32, out: *mut *mut u8) -> u32 {
    match unsafe { element(a, idx) } {
        Some(p) if !out.is_null() => {
            unsafe { *out = p };
            S_OK
        }
        _ => DISP_E_BADINDEX,
    }
}

/// GetElement: a copy the caller owns (a BSTR copied, a reference added).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetElement(a: *mut SafeArray, idx: *const i32, out: *mut u8) -> u32 {
    let Some(p) = (unsafe { element(a, idx) }) else { return DISP_E_BADINDEX };
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let t = vt(a);
        if t == VT_VARIANT {
            (*(out as *mut Variant)).vt = 0;
            return variant::VariantCopy(out as *mut Variant, p as *const Variant);
        }
        core::ptr::copy_nonoverlapping(p, out, (*a).elem as usize);
        variant::own_value(t, out)
    }
}

/// PutElement: the array keeps a copy (of the string the pointer points
/// to for VT_BSTR, of the object pointer for VT_UNKNOWN/VT_DISPATCH, of
/// the VARIANT; else of the bytes `v` points to).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayPutElement(a: *mut SafeArray, idx: *const i32, v: *const u8) -> u32 {
    let Some(p) = (unsafe { element(a, idx) }) else { return DISP_E_BADINDEX };
    unsafe {
        let t = vt(a);
        match t {
            VT_VARIANT => variant::VariantCopy(p as *mut Variant, v as *const Variant),
            VT_BSTR | VT_UNKNOWN | VT_DISPATCH => {
                // `v` is the BSTR or the object itself.
                let mut copy = v as u32;
                let r = variant::own_value(t, &mut copy as *mut u32 as *mut u8);
                if r == S_OK {
                    variant::clear_value(t, p);
                    *(p as *mut u32) = copy;
                }
                r
            }
            _ => {
                if v.is_null() {
                    return E_INVALIDARG;
                }
                core::ptr::copy_nonoverlapping(v, p, (*a).elem as usize);
                S_OK
            }
        }
    }
}

/// Redim: a new count and lower bound for the last dimension (the one
/// stored first).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayRedim(a: *mut SafeArray, new: *const Bound) -> u32 {
    if a.is_null() || new.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if (*a).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        let old = count(a);
        let b = bounds(a);
        let keep = b[0];
        b[0] = *new;
        let n = count(a);
        if n < old {
            clear_elements(a, n, old);
        }
        let d = realloc((*a).data, n.saturating_mul((*a).elem));
        if d.is_null() {
            bounds(a)[0] = keep;
            return E_OUTOFMEMORY;
        }
        (*a).data = d;
    }
    S_OK
}

/// Copy: a descriptor like the array's (its element size, features
/// and element type, whatever made it) with data of its own, each
/// element made its own (strings copied, references added).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCopy(a: *mut SafeArray, out: *mut *mut SafeArray) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    if a.is_null() {
        return S_OK;
    }
    unsafe {
        let dims = (*a).dims as u32;
        let size = 4 + 16 + 8 * dims;
        let p = alloc_zeroed(size);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping((a as *const u8).add(16), p.add(4 + 16), 8 * dims as usize);
        let c = p.add(4) as *mut SafeArray;
        (*c).dims = dims as u16;
        (*c).features = (*a).features & !FADF_PLACED;
        (*c).elem = (*a).elem;
        if (*a).features & FADF_HAVEVARTYPE != 0 {
            (p as *mut u32).write(vt(a) as u32);
        }
        let n = count(a);
        let e = (*a).elem;
        (*c).data = alloc_zeroed(n.saturating_mul(e));
        if (*c).data.is_null() {
            free(p);
            return E_OUTOFMEMORY;
        }
        if !(*a).data.is_null() {
            core::ptr::copy_nonoverlapping((*a).data, (*c).data, (n * e) as usize);
            let t = vt(a);
            for i in 0..n {
                let r = variant::own_value(t, (*c).data.add((i * e) as usize));
                if r != S_OK {
                    // What is not yet its own must not be freed with it.
                    core::ptr::write_bytes((*c).data.add((i * e) as usize), 0, ((n - i) * e) as usize);
                    SafeArrayDestroy(c);
                    return r;
                }
            }
        }
        *out = c;
    }
    S_OK
}
