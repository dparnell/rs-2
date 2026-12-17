//! URLMON: URL monikers and downloads, for the URLs rs2 can reach: files
//! (file: URLs and plain paths). IE 5's setup engine (INSENG.DLL) fetches
//! its cabinets this way from the CD.
//!
//! - CreateURLMoniker(Ex) makes a moniker for a URL (relative to a
//!   context URL moniker's).
//! - RegisterBindStatusCallback keeps an IBindStatusCallback in a bind
//!   context ("_BSCB_Holder_"), CreateAsyncBindCtx(Ex) makes one with it.
//! - BindToStorage reads the file and tells the callback as Windows'
//!   file protocol does: OnStartBinding, OnProgress (BEGINDOWNLOADDATA,
//!   CACHEFILENAMEAVAILABLE with the file's path, ENDDOWNLOADDATA),
//!   OnDataAvailable (all of it at once, an IStream), OnStopBinding. With
//!   BINDF_ASYNCHRONOUS it returns MK_S_ASYNCHRONOUS having done that
//!   (callers wait for OnStopBinding, which has come).
//! - URLDownloadToFile, URLDownloadToCacheFile (the file itself is the
//!   cache file), URLOpenBlockingStream and URLOpenStream; IsValidURL.
//!
//! Other schemes (http:, ftp:) fail with INET_E_RESOURCE_NOT_FOUND.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{CoTaskMemAlloc, Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::{call_method, thunk, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: u32, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, done: *mut u32, ov: u32) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.CopyFileW"]
    fn CopyFileW(src: *const u16, dst: *const u16, fail: i32) -> i32;
    #[link_name = "W32KERN.GlobalAlloc"]
    fn GlobalAlloc(flags: u32, n: u32) -> u32;
    #[link_name = "W32KERN.GlobalLock"]
    fn GlobalLock(h: u32) -> u32;
    #[link_name = "W32KERN.GlobalUnlock"]
    fn GlobalUnlock(h: u32) -> i32;
    #[link_name = "W32KERN.GlobalFree"]
    fn GlobalFree(h: u32) -> u32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(cp: u32, flags: u32, s: *const u8, n: i32, w: *mut u16, wn: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(cp: u32, flags: u32, w: *const u16, wn: i32, s: *mut u8, n: i32, def: u32, used: u32) -> i32;
}

const IID_IMONIKER: Guid = Guid::ole(0x0000_000f);
const IID_IPERSIST: Guid = Guid::ole(0x0000_010c);
const IID_IPERSISTSTREAM: Guid = Guid::ole(0x0000_0109);
const IID_ISTREAM: Guid = Guid::ole(0x0000_000c);
/// {79EAC9C1-BAF9-11CE-8C82-00AA004BA90B}
const IID_IBINDSTATUSCALLBACK: Guid = urlmon_guid(0x79ea_c9c1);
/// {79EAC9C0-...}
const IID_IBINDING: Guid = urlmon_guid(0x79ea_c9c0);
/// {79EAC9D3-...}
const IID_IASYNCMONIKER: Guid = urlmon_guid(0x79ea_c9d3);
/// {79EAC9E0-...}
const CLSID_STDURLMONIKER: Guid = urlmon_guid(0x79ea_c9e0);

pub(crate) const fn urlmon_guid(d1: u32) -> Guid {
    Guid { d1, d2: 0xbaf9, d3: 0x11ce, d4: [0x8c, 0x82, 0x00, 0xaa, 0x00, 0x4b, 0xa9, 0x0b] }
}

const MK_S_ASYNCHRONOUS: u32 = 0x0004_01e8;
const MK_E_NOOBJECT: u32 = 0x8004_01e5;
const MK_E_SYNTAX: u32 = 0x8004_01e4;
const INET_E_RESOURCE_NOT_FOUND: u32 = 0x800c_0005;
const INET_E_UNKNOWN_PROTOCOL: u32 = 0x800c_000d;
const MKSYS_URLMONIKER: u32 = 6;

const BINDF_ASYNCHRONOUS: u32 = 1;
const BSCF_FIRST: u32 = 1;
const BSCF_LAST: u32 = 4;
const BSCF_FULL: u32 = 8;
const BINDSTATUS_BEGINDOWNLOADDATA: u32 = 4;
const BINDSTATUS_ENDDOWNLOADDATA: u32 = 6;
const BINDSTATUS_CACHEFILENAMEAVAILABLE: u32 = 14;
const TYMED_ISTREAM: u32 = 4;

// IBindStatusCallback's slots.
const BSC_ONSTARTBINDING: usize = 3;
const BSC_ONPROGRESS: usize = 6;
const BSC_ONSTOPBINDING: usize = 7;
const BSC_GETBINDINFO: usize = 8;
const BSC_ONDATAAVAILABLE: usize = 9;

/// "_BSCB_Holder_": where a bind context keeps its callback.
const BSCB_HOLDER: [u16; 14] = [95, 66, 83, 67, 66, 95, 72, 111, 108, 100, 101, 114, 95, 0];

fn trace(f: core::fmt::Arguments) {
    if crate::tracing() {
        crate::trace(f);
    }
}

fn add_ref(p: u32) {
    if p != 0 {
        unsafe { call_method(p, 1, &[]) };
    }
}

fn release(p: u32) {
    if p != 0 {
        unsafe { call_method(p, 2, &[]) };
    }
}

unsafe fn out(p: *mut u32, v: u32) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = v };
    S_OK
}

pub(crate) unsafe fn wstr(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { p.add(i).read_unaligned() };
        if c == 0 {
            break;
        }
        v.push(c);
        i += 1;
    }
    v
}

fn wz(s: &[u16]) -> Vec<u16> {
    s.iter().copied().chain(core::iter::once(0)).collect()
}

unsafe fn ansi_to_wide(p: *const u8) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    let mut buf = alloc::vec![0u16; 2100];
    let n = unsafe { MultiByteToWideChar(0, 0, p, -1, buf.as_mut_ptr(), buf.len() as i32) };
    buf.truncate((n.max(1) - 1) as usize);
    buf
}

fn task_wstr(s: &[u16]) -> u32 {
    let p = CoTaskMemAlloc((s.len() as u32 + 1) * 2) as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            *p.add(s.len()) = 0;
        }
    }
    p as u32
}

pub(crate) fn eq_ci(a: &[u16], b: &str) -> bool {
    a.len() == b.len() && a.iter().zip(b.bytes()).all(|(&x, y)| (x as u8).eq_ignore_ascii_case(&y) && x < 128)
}

/// The scheme of a URL ("file", "http"...), if it has one (a drive
/// letter is not a scheme).
pub(crate) fn scheme(url: &[u16]) -> Option<&[u16]> {
    let i = url.iter().position(|&c| c == b':' as u16)?;
    if i < 2 {
        return None;
    }
    url[..i].iter().all(|&c| c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'+' as u16 || c == b'-' as u16 || c == b'.' as u16)).then(|| &url[..i])
}

/// The local path a URL names: a file: URL (its %XX escapes decoded) or
/// a path. None for other schemes.
pub(crate) fn local_path(url: &[u16]) -> Option<Vec<u16>> {
    let rest: &[u16] = match scheme(url) {
        None => return Some(url.iter().map(|&c| if c == b'/' as u16 { b'\\' as u16 } else { c }).collect()),
        Some(s) if eq_ci(s, "file") => &url[5..],
        Some(_) => return None,
    };
    let mut r = rest;
    let slashes = r.iter().take_while(|&&c| c == b'/' as u16 || c == b'\\' as u16).count();
    // file:///C:/x and file://C:\x: a drive; file://server/share: UNC.
    r = &r[slashes..];
    let unc = slashes == 2 && !(r.len() >= 2 && r[1] == b':' as u16) || slashes == 4;
    let mut p: Vec<u16> = Vec::new();
    if unc {
        p.extend_from_slice(&[b'\\' as u16, b'\\' as u16]);
    }
    let mut i = 0;
    while i < r.len() {
        let c = r[i];
        if c == b'%' as u16 && i + 2 < r.len() {
            let h = |c: u16| (c as u8 as char).to_digit(16);
            if let (Some(a), Some(b)) = (h(r[i + 1]), h(r[i + 2])) {
                p.push((a * 16 + b) as u16);
                i += 3;
                continue;
            }
        }
        if c == b'?' as u16 || c == b'#' as u16 {
            break;
        }
        p.push(if c == b'/' as u16 { b'\\' as u16 } else { c });
        i += 1;
    }
    // "C|" is an old form of "C:".
    if p.len() >= 2 && p[1] == b'|' as u16 {
        p[1] = b':' as u16;
    }
    Some(p)
}

/// `rel` against the base URL `base` (its folder).
pub(crate) fn combine(base: &[u16], rel: &[u16]) -> Vec<u16> {
    if scheme(rel).is_some() || rel.first() == Some(&(b'\\' as u16)) || rel.get(1) == Some(&(b':' as u16)) {
        return rel.to_vec();
    }
    let cut = base.iter().rposition(|&c| c == b'/' as u16 || c == b'\\' as u16).map_or(0, |i| i + 1);
    let mut v = base[..cut].to_vec();
    v.extend_from_slice(rel);
    v
}

/// A file's bytes in a new stream (an HGLOBAL freed with it).
fn file_stream(path: &[u16]) -> Result<(u32, u32), u32> {
    let z = wz(path);
    let h = unsafe { CreateFileW(z.as_ptr(), 0x8000_0000, 1 | 2, 0, 3, 0x80, 0) };
    if h == u32::MAX {
        return Err(INET_E_RESOURCE_NOT_FOUND);
    }
    let size = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let g = unsafe { GlobalAlloc(2, size.max(1)) }; // GMEM_MOVEABLE
    if g == 0 {
        unsafe { CloseHandle(h) };
        return Err(E_OUTOFMEMORY);
    }
    let p = unsafe { GlobalLock(g) } as *mut u8;
    let mut done = 0u32;
    let ok = unsafe { ReadFile(h, p, size, &mut done, 0) } != 0 && done == size;
    unsafe {
        GlobalUnlock(g);
        CloseHandle(h);
    }
    if !ok {
        unsafe { GlobalFree(g) };
        return Err(INET_E_RESOURCE_NOT_FOUND);
    }
    let mut stm = 0u32;
    let r = unsafe { crate::ole2::CreateStreamOnHGlobal(g, 1, &mut stm) };
    if r != S_OK {
        unsafe { GlobalFree(g) };
        return Err(r);
    }
    Ok((stm, size))
}

// ---- IBinding: what OnStartBinding gets (a binding already done) ----

#[repr(C)]
struct Binding {
    vtbl: *const u32,
    refs: u32,
}

unsafe extern "stdcall" fn bi_query(this: *mut Binding, iid: *const Guid, o: *mut u32) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IBINDING {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as u32) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

extern "stdcall" fn bi_addref(this: &mut Binding) -> u32 {
    this.refs += 1;
    this.refs
}

unsafe extern "stdcall" fn bi_release(this: *mut Binding) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

extern "stdcall" fn bi_ok1(_this: u32) -> u32 {
    S_OK
}

extern "stdcall" fn bi_ok2(_this: u32, _a: u32) -> u32 {
    S_OK
}

unsafe extern "stdcall" fn bi_get_priority(_this: u32, o: *mut i32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    S_OK
}

unsafe extern "stdcall" fn bi_result(_this: u32, clsid: *mut Guid, result: *mut u32, text: *mut u32, _reserved: u32) -> u32 {
    unsafe {
        if !clsid.is_null() {
            *clsid = Guid::NULL;
        }
        if !result.is_null() {
            *result = S_OK;
        }
        if !text.is_null() {
            *text = 0;
        }
    }
    S_OK
}

thunk!(__bi_query, bi_query, 3);
thunk!(__bi_addref, bi_addref, 1);
thunk!(__bi_release, bi_release, 1);
thunk!(__bi_abort, bi_ok1, 1);
thunk!(__bi_suspend, bi_ok1, 1);
thunk!(__bi_resume, bi_ok1, 1);
thunk!(__bi_set_priority, bi_ok2, 2);
thunk!(__bi_get_priority, bi_get_priority, 2);
thunk!(__bi_result, bi_result, 5);

static BINDING_VTBL: Vtbl<9> = Vtbl([__bi_query, __bi_addref, __bi_release, __bi_abort, __bi_suspend, __bi_resume, __bi_set_priority, __bi_get_priority, __bi_result]);

// ---- The URL moniker ----

#[repr(C)]
struct UrlMk {
    vtbl: *const u32,
    refs: u32,
    url: Vec<u16>,
}

fn new_url(url: Vec<u16>) -> u32 {
    Box::into_raw(Box::new(UrlMk { vtbl: URL_VTBL.ptr(), refs: 1, url })) as u32
}

fn url_of(mk: u32) -> Option<Vec<u16>> {
    if mk == 0 || unsafe { *(mk as *const *const u32) } != URL_VTBL.ptr() {
        return None;
    }
    Some(unsafe { (*(mk as *const UrlMk)).url.clone() })
}

unsafe extern "stdcall" fn um_query(this: *mut UrlMk, iid: *const Guid, o: *mut u32) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IMONIKER || *g == IID_IPERSIST || *g == IID_IPERSISTSTREAM || *g == IID_IASYNCMONIKER {
        unsafe { (*this).refs += 1 };
        unsafe { out(o, this as u32) }
    } else {
        unsafe { *o = 0 };
        E_NOINTERFACE
    }
}

extern "stdcall" fn um_addref(this: &mut UrlMk) -> u32 {
    this.refs += 1;
    this.refs
}

unsafe extern "stdcall" fn um_release(this: *mut UrlMk) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn um_class(_this: u32, o: *mut Guid) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = CLSID_STDURLMONIKER };
    S_OK
}

extern "stdcall" fn um_dirty(_this: u32) -> u32 {
    S_FALSE
}

extern "stdcall" fn um_notimpl2(_this: u32, _a: u32) -> u32 {
    E_NOTIMPL
}

extern "stdcall" fn um_notimpl3(_this: u32, _a: u32, _b: u32) -> u32 {
    E_NOTIMPL
}

unsafe extern "stdcall" fn um_size(this: &mut UrlMk, o: *mut u64) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { o.write_unaligned(8 + this.url.len() as u64 * 2) };
    S_OK
}

/// The bind context's callback (AddRef'd), if any.
fn callback_of(bc: u32) -> u32 {
    if bc == 0 {
        return 0;
    }
    let mut unk = 0u32;
    // IBindCtx::GetObjectParam is slot 10.
    if unsafe { call_method(bc, 10, &[BSCB_HOLDER.as_ptr() as u32, &mut unk as *mut u32 as u32]) } != S_OK || unk == 0 {
        return 0;
    }
    let mut cb = 0u32;
    unsafe { call_method(unk, 0, &[&IID_IBINDSTATUSCALLBACK as *const Guid as u32, &mut cb as *mut u32 as u32]) };
    release(unk);
    cb
}

/// Bind the URL: its data as a stream, told to `cb` as Windows' file
/// protocol tells it. Returns the stream (AddRef'd for the caller) and
/// whether the binding was asynchronous.
fn bind(url: &[u16], cb: u32) -> Result<(u32, bool), u32> {
    let mut bindf = 0u32;
    let mut info = [0u32; 32];
    if cb != 0 {
        info[0] = 0x54; // BINDINFO's size (IE 5)
        unsafe { call_method(cb, BSC_GETBINDINFO, &[&mut bindf as *mut u32 as u32, info.as_mut_ptr() as u32]) };
        let b = Box::into_raw(Box::new(Binding { vtbl: BINDING_VTBL.ptr(), refs: 1 })) as u32;
        let r = unsafe { call_method(cb, BSC_ONSTARTBINDING, &[0, b]) };
        release(b);
        if r & 0x8000_0000 != 0 {
            return Err(r);
        }
    }
    let async_ = bindf & BINDF_ASYNCHRONOUS != 0;
    let urlz = wz(url);
    let res = match local_path(url) {
        Some(p) => file_stream(&p).map(|(s, n)| (s, n, p)),
        None => Err(if scheme(url).is_some() { INET_E_RESOURCE_NOT_FOUND } else { INET_E_UNKNOWN_PROTOCOL }),
    };
    trace(format_args!("URL moniker bind {} -> {:?}", alloc::string::String::from_utf16_lossy(url), res.as_ref().map(|r| r.1).map_err(|e| *e)));
    match res {
        Ok((stm, size, path)) => {
            if cb != 0 {
                let pz = wz(&path);
                unsafe {
                    call_method(cb, BSC_ONPROGRESS, &[0, size, BINDSTATUS_BEGINDOWNLOADDATA, urlz.as_ptr() as u32]);
                    call_method(cb, BSC_ONPROGRESS, &[size, size, BINDSTATUS_CACHEFILENAMEAVAILABLE, pz.as_ptr() as u32]);
                    call_method(cb, BSC_ONPROGRESS, &[size, size, BINDSTATUS_ENDDOWNLOADDATA, urlz.as_ptr() as u32]);
                }
                // FORMATETC (no format, content, all of it, a stream) and
                // STGMEDIUM.
                let fmt: [u32; 5] = [0, 0, 1, u32::MAX, TYMED_ISTREAM];
                let med: [u32; 3] = [TYMED_ISTREAM, stm, 0];
                unsafe {
                    call_method(cb, BSC_ONDATAAVAILABLE, &[BSCF_FIRST | BSCF_LAST | BSCF_FULL, size, fmt.as_ptr() as u32, med.as_ptr() as u32]);
                    call_method(cb, BSC_ONSTOPBINDING, &[S_OK, 0]);
                }
            }
            Ok((stm, async_))
        }
        Err(e) => {
            if cb != 0 {
                unsafe { call_method(cb, BSC_ONSTOPBINDING, &[e, 0]) };
            }
            Err(e)
        }
    }
}

unsafe extern "stdcall" fn um_bind_storage(this: &mut UrlMk, bc: u32, _left: u32, iid: *const Guid, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    let cb = callback_of(bc);
    let r = bind(&this.url, cb);
    release(cb);
    match r {
        Ok((stm, async_)) => {
            if async_ {
                release(stm);
                return MK_S_ASYNCHRONOUS;
            }
            if !iid.is_null() && unsafe { *iid } != IID_ISTREAM && unsafe { *iid } != IID_IUNKNOWN {
                release(stm);
                return E_NOINTERFACE;
            }
            unsafe { *o = stm };
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "stdcall" fn um_bind(_this: u32, _bc: u32, _left: u32, _iid: u32, o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    MK_E_NOOBJECT
}

unsafe extern "stdcall" fn um_reduce(this: u32, _bc: u32, _how: u32, _left: u32, o: *mut u32) -> u32 {
    add_ref(this);
    unsafe { out(o, this) };
    0x0004_01e2 // MK_S_REDUCED_TO_SELF
}

unsafe extern "stdcall" fn um_compose(_this: u32, _right: u32, _only: u32, o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn um_enum(_this: u32, _fwd: u32, o: *mut u32) -> u32 {
    unsafe { out(o, 0) }
}

extern "stdcall" fn um_is_equal(this: &mut UrlMk, other: u32) -> u32 {
    if url_of(other).is_some_and(|u| u == this.url) { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn um_hash(this: &mut UrlMk, o: *mut u32) -> u32 {
    let h = this.url.iter().fold(0u32, |h, &c| h.wrapping_mul(31).wrapping_add(c as u32));
    unsafe { out(o, h) }
}

extern "stdcall" fn um_is_running(_this: u32, _bc: u32, _left: u32, _newly: u32) -> u32 {
    S_FALSE
}

unsafe extern "stdcall" fn um_time(_this: u32, _bc: u32, _left: u32, _ft: u32) -> u32 {
    0x8004_01e3 // MK_E_UNAVAILABLE
}

unsafe extern "stdcall" fn um_inverse(_this: u32, o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    0x8004_01ec // MK_E_NOINVERSE
}

unsafe extern "stdcall" fn um_prefix(_this: u32, _other: u32, o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn um_name(this: &mut UrlMk, _bc: u32, _left: u32, o: *mut u32) -> u32 {
    unsafe { out(o, task_wstr(&this.url)) }
}

unsafe extern "stdcall" fn um_parse(_this: u32, _bc: u32, _left: u32, _name: u32, _eaten: u32, o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    MK_E_SYNTAX
}

unsafe extern "stdcall" fn um_is_system(_this: u32, o: *mut u32) -> u32 {
    unsafe { out(o, MKSYS_URLMONIKER) }
}

thunk!(__um_query, um_query, 3);
thunk!(__um_addref, um_addref, 1);
thunk!(__um_release, um_release, 1);
thunk!(__um_class, um_class, 2);
thunk!(__um_dirty, um_dirty, 1);
thunk!(__um_load, um_notimpl2, 2);
thunk!(__um_save, um_notimpl3, 3);
thunk!(__um_size, um_size, 2);
thunk!(__um_bind, um_bind, 5);
thunk!(__um_bind_storage, um_bind_storage, 5);
thunk!(__um_reduce, um_reduce, 5);
thunk!(__um_compose, um_compose, 4);
thunk!(__um_enum, um_enum, 3);
thunk!(__um_is_equal, um_is_equal, 2);
thunk!(__um_hash, um_hash, 2);
thunk!(__um_is_running, um_is_running, 4);
thunk!(__um_time, um_time, 4);
thunk!(__um_inverse, um_inverse, 2);
thunk!(__um_prefix, um_prefix, 3);
thunk!(__um_relative, um_prefix, 3);
thunk!(__um_name, um_name, 4);
thunk!(__um_parse, um_parse, 6);
thunk!(__um_is_system, um_is_system, 2);

static URL_VTBL: Vtbl<23> = Vtbl([
    __um_query,
    __um_addref,
    __um_release,
    __um_class,
    __um_dirty,
    __um_load,
    __um_save,
    __um_size,
    __um_bind,
    __um_bind_storage,
    __um_reduce,
    __um_compose,
    __um_enum,
    __um_is_equal,
    __um_hash,
    __um_is_running,
    __um_time,
    __um_inverse,
    __um_prefix,
    __um_relative,
    __um_name,
    __um_parse,
    __um_is_system,
]);

// ---- The exports ----

/// CreateURLMoniker(context, url, moniker): `url` relative to the
/// context's URL when it has no scheme of its own.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateURLMoniker(ctx: u32, url: *const u16, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if url.is_null() {
        return E_INVALIDARG;
    }
    let mut u = unsafe { wstr(url) };
    if let Some(base) = url_of(ctx) {
        u = combine(&base, &u);
    }
    trace(format_args!("CreateURLMoniker {}", alloc::string::String::from_utf16_lossy(&u)));
    unsafe { out(o, new_url(u)) }
}

/// CreateURLMonikerEx(context, url, moniker, flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateURLMonikerEx(ctx: u32, url: *const u16, o: *mut u32, _flags: u32) -> u32 {
    unsafe { CreateURLMoniker(ctx, url, o) }
}

/// RegisterBindStatusCallback(bc, callback, previous, reserved).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterBindStatusCallback(bc: u32, cb: u32, prev: *mut u32, _reserved: u32) -> u32 {
    if bc == 0 || cb == 0 {
        return E_INVALIDARG;
    }
    let old = callback_of(bc);
    if prev.is_null() {
        release(old);
    } else {
        unsafe { *prev = old };
    }
    // IBindCtx::RegisterObjectParam (slot 9).
    unsafe { call_method(bc, 9, &[BSCB_HOLDER.as_ptr() as u32, cb]) }
}

/// RevokeBindStatusCallback(bc, callback).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RevokeBindStatusCallback(bc: u32, cb: u32) -> u32 {
    if bc == 0 || cb == 0 {
        return E_INVALIDARG;
    }
    let cur = callback_of(bc);
    release(cur);
    if cur != cb {
        return E_FAIL_;
    }
    // IBindCtx::RevokeObjectParam (slot 12).
    unsafe { call_method(bc, 12, &[BSCB_HOLDER.as_ptr() as u32]) };
    S_OK
}

const E_FAIL_: u32 = 0x8000_4005;

/// CreateAsyncBindCtx(reserved, callback, formats, bc).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateAsyncBindCtx(_reserved: u32, cb: u32, _fmt: u32, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let r = unsafe { crate::moniker::CreateBindCtx(0, o) };
    if r != S_OK {
        return r;
    }
    if cb != 0 {
        unsafe { RegisterBindStatusCallback(*o, cb, core::ptr::null_mut(), 0) };
    }
    S_OK
}

/// CreateAsyncBindCtxEx(bc, options, callback, formats, new bc, reserved).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateAsyncBindCtxEx(_bc: u32, _opts: u32, cb: u32, fmt: u32, o: *mut u32, _reserved: u32) -> u32 {
    unsafe { CreateAsyncBindCtx(0, cb, fmt, o) }
}

/// IsValidURL(bc, url, reserved): S_OK for a URL with a scheme.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsValidURL(_bc: u32, url: *const u16, _reserved: u32) -> u32 {
    if url.is_null() {
        return E_INVALIDARG;
    }
    if scheme(&unsafe { wstr(url) }).is_some() { S_OK } else { S_FALSE }
}

/// A download's binding with a caller's callback (or none): Windows
/// tells it OnStartBinding ... OnStopBinding as for a moniker.
fn download(url: &[u16], cb: u32) -> Result<u32, u32> {
    bind(url, cb).map(|(s, _)| s)
}

/// URLDownloadToFileW(caller, url, file, reserved, callback).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLDownloadToFileW(_caller: u32, url: *const u16, file: *const u16, _reserved: u32, cb: u32) -> u32 {
    if url.is_null() || file.is_null() {
        return E_INVALIDARG;
    }
    let u = unsafe { wstr(url) };
    let Some(src) = local_path(&u) else { return INET_E_RESOURCE_NOT_FOUND };
    match download(&u, cb) {
        Ok(s) => {
            release(s);
            let sz = wz(&src);
            if unsafe { CopyFileW(sz.as_ptr(), file, 0) } == 0 { INET_E_RESOURCE_NOT_FOUND } else { S_OK }
        }
        Err(e) => e,
    }
}

/// URLDownloadToFileA.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLDownloadToFileA(caller: u32, url: *const u8, file: *const u8, reserved: u32, cb: u32) -> u32 {
    let u = wz(&unsafe { ansi_to_wide(url) });
    let f = wz(&unsafe { ansi_to_wide(file) });
    unsafe { URLDownloadToFileW(caller, u.as_ptr(), f.as_ptr(), reserved, cb) }
}

/// URLDownloadToCacheFileW(caller, url, buffer, chars, reserved,
/// callback): a local file is its own cache file.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLDownloadToCacheFileW(_caller: u32, url: *const u16, buf: *mut u16, n: u32, _reserved: u32, cb: u32) -> u32 {
    if url.is_null() || buf.is_null() || n == 0 {
        return E_INVALIDARG;
    }
    let u = unsafe { wstr(url) };
    let Some(path) = local_path(&u) else { return INET_E_RESOURCE_NOT_FOUND };
    match download(&u, cb) {
        Ok(s) => {
            release(s);
            if path.len() + 1 > n as usize {
                return E_OUTOFMEMORY;
            }
            unsafe {
                core::ptr::copy_nonoverlapping(path.as_ptr(), buf, path.len());
                *buf.add(path.len()) = 0;
            }
            S_OK
        }
        Err(e) => e,
    }
}

/// URLDownloadToCacheFileA.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLDownloadToCacheFileA(caller: u32, url: *const u8, buf: *mut u8, n: u32, reserved: u32, cb: u32) -> u32 {
    if buf.is_null() || n == 0 {
        return E_INVALIDARG;
    }
    let u = wz(&unsafe { ansi_to_wide(url) });
    let mut w = alloc::vec![0u16; n as usize + 1];
    let r = unsafe { URLDownloadToCacheFileW(caller, u.as_ptr(), w.as_mut_ptr(), n, reserved, cb) };
    if r == S_OK {
        unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), -1, buf, n as i32, 0, 0) };
    }
    r
}

/// URLOpenBlockingStreamW(caller, url, stream, reserved, callback).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLOpenBlockingStreamW(_caller: u32, url: *const u16, o: *mut u32, _reserved: u32, cb: u32) -> u32 {
    if url.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    match download(&unsafe { wstr(url) }, cb) {
        Ok(s) => unsafe { out(o, s) },
        Err(e) => e,
    }
}

/// URLOpenBlockingStreamA.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLOpenBlockingStreamA(caller: u32, url: *const u8, o: *mut u32, reserved: u32, cb: u32) -> u32 {
    let u = wz(&unsafe { ansi_to_wide(url) });
    unsafe { URLOpenBlockingStreamW(caller, u.as_ptr(), o, reserved, cb) }
}

/// URLOpenStreamW(caller, url, reserved, callback): the data goes to
/// the callback.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLOpenStreamW(_caller: u32, url: *const u16, _reserved: u32, cb: u32) -> u32 {
    if url.is_null() {
        return E_INVALIDARG;
    }
    match download(&unsafe { wstr(url) }, cb) {
        Ok(s) => {
            release(s);
            S_OK
        }
        Err(e) => e,
    }
}

/// URLOpenStreamA.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn URLOpenStreamA(caller: u32, url: *const u8, reserved: u32, cb: u32) -> u32 {
    let u = wz(&unsafe { ansi_to_wide(url) });
    unsafe { URLOpenStreamW(caller, u.as_ptr(), reserved, cb) }
}
