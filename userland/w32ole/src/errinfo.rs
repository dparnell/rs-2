//! Error info: CreateErrorInfo's object (ICreateErrorInfo and
//! IErrorInfo), each thread's current one (SetErrorInfo, GetErrorInfo),
//! and EXCEPINFO filled from it (ITypeInfo::Invoke's DISP_E_EXCEPTION).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_ICREATEERRORINFO, IID_IERRORINFO, IID_IUNKNOWN};
use crate::{bstr, call_method, thunk, wstr, GetCurrentThreadId, Global, E_INVALIDARG, E_NOINTERFACE, E_POINTER, S_FALSE, S_OK};

#[repr(C)]
pub struct ErrorInfo {
    vtbl: *const u32,
    create_vtbl: *const u32,
    refs: u32,
    guid: Guid,
    source: Vec<u16>,
    desc: Vec<u16>,
    help: Vec<u16>,
    ctx: u32,
}

/// The object of an IErrorInfo or ICreateErrorInfo pointer.
unsafe fn obj(p: u32) -> *mut ErrorInfo {
    unsafe {
        if *(p as *const *const u32) == CREATE_VTBL.ptr() { (p - 4) as *mut ErrorInfo } else { p as *mut ErrorInfo }
    }
}

unsafe extern "stdcall" fn ei_query(this: u32, iid: *const Guid, out: *mut u32) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let o = unsafe { obj(this) };
    let g = unsafe { &*iid };
    let p = if *g == IID_IUNKNOWN || *g == IID_IERRORINFO {
        o as u32
    } else if *g == IID_ICREATEERRORINFO {
        o as u32 + 4
    } else {
        unsafe { *out = 0 };
        return E_NOINTERFACE;
    };
    unsafe {
        (*o).refs += 1;
        *out = p;
    }
    S_OK
}

unsafe extern "stdcall" fn ei_add_ref(this: u32) -> u32 {
    let o = unsafe { obj(this) };
    unsafe {
        (*o).refs += 1;
        (*o).refs
    }
}

unsafe extern "stdcall" fn ei_release(this: u32) -> u32 {
    let o = unsafe { obj(this) };
    unsafe {
        (*o).refs -= 1;
        let n = (*o).refs;
        if n == 0 {
            drop(Box::from_raw(o));
        }
        n
    }
}

unsafe extern "stdcall" fn ei_guid(this: u32, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = (*obj(this)).guid };
    S_OK
}

fn give(out: *mut *mut u16, s: &[u16]) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = if s.is_empty() { core::ptr::null_mut() } else { bstr::from_slice(s) } };
    S_OK
}

unsafe extern "stdcall" fn ei_source(this: u32, out: *mut *mut u16) -> u32 {
    give(out, unsafe { &(*obj(this)).source })
}

unsafe extern "stdcall" fn ei_desc(this: u32, out: *mut *mut u16) -> u32 {
    give(out, unsafe { &(*obj(this)).desc })
}

unsafe extern "stdcall" fn ei_help(this: u32, out: *mut *mut u16) -> u32 {
    give(out, unsafe { &(*obj(this)).help })
}

unsafe extern "stdcall" fn ei_ctx(this: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = (*obj(this)).ctx };
    S_OK
}

unsafe extern "stdcall" fn cei_guid(this: u32, g: *const Guid) -> u32 {
    if !g.is_null() {
        unsafe { (*obj(this)).guid = *g };
    }
    S_OK
}

unsafe extern "stdcall" fn cei_source(this: u32, s: *const u16) -> u32 {
    unsafe { (*obj(this)).source = wstr(s).to_vec() };
    S_OK
}

unsafe extern "stdcall" fn cei_desc(this: u32, s: *const u16) -> u32 {
    unsafe { (*obj(this)).desc = wstr(s).to_vec() };
    S_OK
}

unsafe extern "stdcall" fn cei_help(this: u32, s: *const u16) -> u32 {
    unsafe { (*obj(this)).help = wstr(s).to_vec() };
    S_OK
}

unsafe extern "stdcall" fn cei_ctx(this: u32, c: u32) -> u32 {
    unsafe { (*obj(this)).ctx = c };
    S_OK
}

thunk!(__ei_query, ei_query, 3);
thunk!(__ei_add_ref, ei_add_ref, 1);
thunk!(__ei_release, ei_release, 1);
thunk!(__ei_guid, ei_guid, 2);
thunk!(__ei_source, ei_source, 2);
thunk!(__ei_desc, ei_desc, 2);
thunk!(__ei_help, ei_help, 2);
thunk!(__ei_ctx, ei_ctx, 2);
thunk!(__cei_guid, cei_guid, 2);
thunk!(__cei_source, cei_source, 2);
thunk!(__cei_desc, cei_desc, 2);
thunk!(__cei_help, cei_help, 2);
thunk!(__cei_ctx, cei_ctx, 2);

static ERROR_VTBL: crate::typeinfo::Vtbl<8> =
    crate::typeinfo::Vtbl([__ei_query, __ei_add_ref, __ei_release, __ei_guid, __ei_source, __ei_desc, __ei_help, __ei_ctx]);
static CREATE_VTBL: crate::typeinfo::Vtbl<8> =
    crate::typeinfo::Vtbl([__ei_query, __ei_add_ref, __ei_release, __cei_guid, __cei_source, __cei_desc, __cei_help, __cei_ctx]);

/// A new error info object (one reference): its IErrorInfo pointer.
pub fn new_error(guid: Guid, source: &[u16], desc: &[u16], help: &[u16], ctx: u32) -> u32 {
    Box::into_raw(Box::new(ErrorInfo {
        vtbl: ERROR_VTBL.ptr(),
        create_vtbl: CREATE_VTBL.ptr(),
        refs: 1,
        guid,
        source: source.to_vec(),
        desc: desc.to_vec(),
        help: help.to_vec(),
        ctx,
    })) as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateErrorInfo(out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = new_error(Guid::NULL, &[], &[], &[], 0) + 4 };
    S_OK
}

/// Each thread's current error info: (thread, IErrorInfo).
static CURRENT: Global<Vec<(u32, u32)>> = Global::new(Vec::new());

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetErrorInfo(_res: u32, info: u32) -> u32 {
    if info != 0 {
        unsafe { crate::add_ref(info) };
    }
    let tid = unsafe { GetCurrentThreadId() };
    let old = CURRENT.with(|c| {
        let old = c.iter().position(|e| e.0 == tid).map(|i| c.swap_remove(i).1);
        if info != 0 {
            c.push((tid, info));
        }
        old
    });
    if let Some(o) = old {
        unsafe { crate::release(o) };
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetErrorInfo(_res: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let tid = unsafe { GetCurrentThreadId() };
    let cur = CURRENT.with(|c| c.iter().position(|e| e.0 == tid).map(|i| c.swap_remove(i).1));
    unsafe { *out = cur.unwrap_or(0) };
    if cur.is_some() { S_OK } else { S_FALSE }
}

/// An IErrorInfo's fields: (guid, source, description, help file,
/// context).
pub unsafe fn fields(info: u32) -> (Guid, Vec<u16>, Vec<u16>, Vec<u16>, u32) {
    let s = |slot: usize| -> Vec<u16> {
        let mut b: *mut u16 = core::ptr::null_mut();
        unsafe { call_method(info, slot, &[&mut b as *mut *mut u16 as u32]) };
        let v = unsafe { wstr(b) }.to_vec();
        unsafe { bstr::SysFreeString(b) };
        v
    };
    let mut g = Guid::NULL;
    let mut ctx = 0u32;
    unsafe {
        call_method(info, 3, &[&mut g as *mut Guid as u32]);
        call_method(info, 7, &[&mut ctx as *mut u32 as u32]);
    }
    (g, s(4), s(5), s(6), ctx)
}

/// Fill an EXCEPINFO for a failed call (`hr`) from the thread's error
/// info (taking it).
pub unsafe fn fill_excepinfo(exc: u32, hr: u32) {
    let p = exc as *mut u8;
    unsafe {
        core::ptr::write_bytes(p, 0, 32);
        (p.add(28) as *mut u32).write(hr);
        let mut info = 0;
        if GetErrorInfo(0, &mut info) == S_OK && info != 0 {
            let (_, src, desc, help, ctx) = fields(info);
            crate::release(info);
            let b = |s: &[u16]| if s.is_empty() { 0 } else { bstr::from_slice(s) as u32 };
            (p.add(4) as *mut u32).write(b(&src));
            (p.add(8) as *mut u32).write(b(&desc));
            (p.add(12) as *mut u32).write(b(&help));
            (p.add(16) as *mut u32).write(ctx);
        }
    }
}
