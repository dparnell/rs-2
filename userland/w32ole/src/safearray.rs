//! SAFEARRAYs. The descriptor's bounds are stored in reverse order (the
//! last dimension first), as Windows keeps them; the first index varies
//! fastest in the data. The element type is kept before the descriptor
//! (FADF_HAVEVARTYPE).

use crate::com::Guid;
use crate::variant::{self, Variant, VT_BSTR, VT_DECIMAL, VT_DISPATCH, VT_RECORD, VT_UNKNOWN, VT_VARIANT};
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

/// What comes before a descriptor: the element type, the IRecordInfo
/// (FADF_RECORD) or the interface's GUID (FADF_HAVEIID, all 16 bytes).
const PRE: usize = 16;
/// The descriptor without its bounds.
const HEAD: usize = size_of::<SafeArray>();

fn descriptor_size(dims: u32) -> usize {
    PRE + HEAD + size_of::<Bound>() * dims as usize
}

const FADF_RECORD: u16 = 0x20;
const FADF_HAVEIID: u16 = 0x40;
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
    unsafe { core::slice::from_raw_parts_mut((a as *mut u8).add(HEAD) as *mut Bound, (*a).dims as usize) }
}

/// The element type: the one kept before the descriptor
/// (FADF_HAVEVARTYPE), else what the features say (a descriptor from
/// SafeArrayAllocDescriptor, as MIDAS makes its data packets), else
/// plain bytes (VT_EMPTY).
unsafe fn vt(a: *const SafeArray) -> u16 {
    let f = unsafe { (*a).features };
    if f & FADF_RECORD != 0 {
        return VT_RECORD;
    }
    if f & FADF_HAVEVARTYPE != 0 {
        return unsafe { *(a as *const u32).sub(1) as u16 };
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
    let elem = match vt {
        VT_DECIMAL => 16,
        // (SafeArrayCreateEx sets it from the record's type.)
        VT_RECORD => 0,
        _ => variant::size_of(vt).ok_or(DISP_E_BADVARTYPE)?,
    };
    let p = alloc_zeroed(descriptor_size(dims));
    if p.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    unsafe {
        let a = p.add(PRE) as *mut SafeArray;
        (a as *mut u32).sub(1).write(vt as u32);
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
        (*a).data = alloc_zeroed(n as usize);
        if (*a).data.is_null() {
            free((a as *mut u8).sub(PRE));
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

/// The IRecordInfo of an array of records.
unsafe fn record_info(a: *mut SafeArray) -> usize {
    unsafe { if (*a).features & FADF_RECORD != 0 { *(a as *const usize).sub(1) } else { 0 } }
}

/// Free a descriptor, and its record type's reference.
unsafe fn free_descriptor(a: *mut SafeArray) {
    unsafe {
        crate::release(record_info(a));
        free((a as *mut u8).sub(PRE));
    }
}

/// Free what elements `from..to` own.
unsafe fn clear_elements(a: *mut SafeArray, from: u32, to: u32) {
    let t = unsafe { vt(a) };
    let e = unsafe { (*a).elem };
    if t == VT_RECORD {
        let info = unsafe { record_info(a) };
        for i in from..to {
            if info != 0 {
                unsafe { crate::call_method(info, 4, &[(*a).data.add((i * e) as usize) as usize]) };
            }
        }
        return;
    }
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
        free_descriptor(a);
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
    let p = alloc_zeroed(descriptor_size(dims));
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        let a = p.add(PRE) as *mut SafeArray;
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
        (*a).data = alloc_zeroed(n.max(1) as usize);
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
        free_descriptor(a);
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
        if t == VT_RECORD {
            return crate::call_method(record_info(a), 5, &[p as usize, out as usize]);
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
            VT_RECORD => crate::call_method(record_info(a), 5, &[v as usize, p as usize]),
            VT_BSTR | VT_UNKNOWN | VT_DISPATCH => {
                // `v` is the BSTR or the object itself.
                let mut copy = v as usize;
                let r = variant::own_value(t, &mut copy as *mut usize as *mut u8);
                if r == S_OK {
                    variant::clear_value(t, p);
                    *(p as *mut usize) = copy;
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
        let d = realloc((*a).data, n.saturating_mul((*a).elem) as usize);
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
        let p = alloc_zeroed(descriptor_size(dims));
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping((a as *const u8).add(HEAD), p.add(PRE + HEAD), size_of::<Bound>() * dims as usize);
        let c = p.add(PRE) as *mut SafeArray;
        (*c).dims = dims as u16;
        (*c).features = (*a).features & !FADF_PLACED;
        (*c).elem = (*a).elem;
        // (The element type, record type or interface before it.)
        core::ptr::copy_nonoverlapping((a as *const u8).sub(before(a)), (c as *mut u8).sub(before(a)), before(a));
        crate::add_ref(record_info(c));
        let n = count(a);
        let e = (*a).elem;
        (*c).data = alloc_zeroed(n.saturating_mul(e) as usize);
        if (*c).data.is_null() {
            free(p);
            return E_OUTOFMEMORY;
        }
        if !(*a).data.is_null() {
            let r = copy_elements(a, c, n);
            if r != S_OK {
                SafeArrayDestroy(c);
                return r;
            }
        }
        *out = c;
    }
    S_OK
}

/// How many bytes before a descriptor mean something.
unsafe fn before(a: *const SafeArray) -> usize {
    match unsafe { (*a).features } {
        f if f & FADF_HAVEIID != 0 => 16,
        f if f & FADF_RECORD != 0 => crate::PTR,
        f if f & FADF_HAVEVARTYPE != 0 => 4,
        _ => 0,
    }
}

/// Copies of `n` elements of `a` in `c`, whose data is clear: each made
/// its own.
unsafe fn copy_elements(a: *mut SafeArray, c: *mut SafeArray, n: u32) -> u32 {
    unsafe {
        let (t, e) = (vt(a), (*a).elem);
        if t == VT_RECORD {
            for i in 0..n {
                let o = (i * e) as usize;
                let r = crate::call_method(record_info(a), 5, &[(*a).data.add(o) as usize, (*c).data.add(o) as usize]);
                if r != S_OK {
                    return r;
                }
            }
            return S_OK;
        }
        core::ptr::copy_nonoverlapping((*a).data, (*c).data, (n * e) as usize);
        for i in 0..n {
            let r = variant::own_value(t, (*c).data.add((i * e) as usize));
            if r != S_OK {
                // What is not yet its own must not be freed with it.
                core::ptr::write_bytes((*c).data.add((i * e) as usize), 0, ((n - i) * e) as usize);
                return r;
            }
        }
    }
    S_OK
}

/// SafeArrayCopyData: the elements of `a` into `b`, an array of the same
/// shape.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCopyData(a: *mut SafeArray, b: *mut SafeArray) -> u32 {
    if a.is_null() || b.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if (*a).dims != (*b).dims || (*a).elem != (*b).elem || bounds(a).iter().zip(bounds(b).iter()).any(|(x, y)| x.count != y.count) {
            return E_INVALIDARG;
        }
        if (*a).data.is_null() || (*b).data.is_null() {
            return E_INVALIDARG;
        }
        let n = count(a);
        clear_elements(b, 0, n);
        core::ptr::write_bytes((*b).data, 0, (n * (*b).elem) as usize);
        copy_elements(a, b, n)
    }
}

/// SafeArrayAllocDescriptorEx: a descriptor for elements of type `vt`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayAllocDescriptorEx(vt: u32, dims: u32, out: *mut *mut SafeArray) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { descriptor(vt as u16, dims) } {
        Ok(a) => {
            unsafe { *out = a };
            S_OK
        }
        Err(e) => e,
    }
}

/// SafeArrayCreateEx: `extra` is the IRecordInfo of VT_RECORD elements,
/// the IID of objects.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCreateEx(vt: u32, dims: u32, b: *const Bound, extra: usize) -> *mut SafeArray {
    let none = core::ptr::null_mut();
    if b.is_null() || dims == 0 {
        return none;
    }
    let given = unsafe { core::slice::from_raw_parts(b, dims as usize) };
    if vt as u16 == VT_RECORD {
        if extra == 0 {
            return none;
        }
        unsafe {
            let Ok(a) = descriptor(VT_RECORD, dims) else { return none };
            let mut size = 0u32;
            crate::call_method(extra, 8, &[&mut size as *mut u32 as usize]);
            (*a).elem = size;
            (*a).features = 0;
            SafeArraySetRecordInfo(a, extra);
            for (d, g) in bounds(a).iter_mut().zip(given.iter().rev()) {
                *d = *g;
            }
            if SafeArrayAllocData(a) != S_OK {
                free_descriptor(a);
                return none;
            }
            return a;
        }
    }
    let a = unsafe { create(vt as u16, given) };
    if !a.is_null() && extra != 0 && matches!(vt as u16, VT_UNKNOWN | VT_DISPATCH) {
        unsafe { SafeArraySetIID(a, extra as *const Guid) };
    }
    a
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayCreateVectorEx(vt: u32, lower: i32, n: u32, extra: usize) -> *mut SafeArray {
    unsafe { SafeArrayCreateEx(vt, 1, &Bound { count: n, lower }, extra) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArraySetRecordInfo(a: *mut SafeArray, info: usize) -> u32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        crate::add_ref(info);
        crate::release(record_info(a));
        (a as *mut usize).sub(1).write(info);
        (*a).features = (*a).features & !FADF_HAVEVARTYPE | FADF_RECORD;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetRecordInfo(a: *mut SafeArray, out: *mut usize) -> u32 {
    if a.is_null() || out.is_null() || unsafe { (*a).features } & FADF_RECORD == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *out = record_info(a);
        crate::add_ref(*out);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArraySetIID(a: *mut SafeArray, iid: *const Guid) -> u32 {
    if a.is_null() || iid.is_null() || unsafe { (*a).features } & (FADF_UNKNOWN | FADF_DISPATCH) == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        // (The GUID takes the element type's place: the features have it.)
        (*a).features = (*a).features & !FADF_HAVEVARTYPE | FADF_HAVEIID;
        core::ptr::copy_nonoverlapping(iid as *const u8, (a as *mut u8).sub(16), 16);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SafeArrayGetIID(a: *mut SafeArray, out: *mut Guid) -> u32 {
    if a.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let g = match unsafe { (*a).features } {
        f if f & FADF_HAVEIID != 0 => unsafe { (a as *const u8).sub(16).cast::<Guid>().read_unaligned() },
        f if f & FADF_DISPATCH != 0 => crate::com::IID_IDISPATCH,
        f if f & FADF_UNKNOWN != 0 => crate::com::IID_IUNKNOWN,
        _ => return E_INVALIDARG,
    };
    unsafe { out.write_unaligned(g) };
    S_OK
}

/// VectorFromBstr: a string's bytes as an array of bytes, and back.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VectorFromBstr(b: *const u16, out: *mut *mut SafeArray) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let n = crate::bstr::byte_len(b);
        let a = create(variant::VT_UI1, &[Bound { count: n, lower: 0 }]);
        *out = a;
        if a.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(b as *const u8, (*a).data, n as usize);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BstrFromVector(a: *mut SafeArray, out: *mut *mut u16) -> u32 {
    if a.is_null() || out.is_null() || unsafe { (*a).dims != 1 || (*a).elem != 1 } {
        return E_INVALIDARG;
    }
    unsafe {
        *out = crate::bstr::alloc_bytes((*a).data, count(a));
        if (*out).is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}
