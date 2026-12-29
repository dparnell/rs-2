//! URLMON's zones and URL arithmetic: the Internet Security Manager
//! (.NET asks it which zone an assembly's file is in whenever one is
//! loaded by path), the zone manager, and CoInternetParseUrl,
//! CombineUrl, CompareUrl, QueryInfo, the feature switches.
//!
//! A file on a drive is of the local machine's zone (0), one named
//! \\server\share of the intranet's (1), anything else the Internet's
//! (3). Every action is allowed: rs2 has no browser to restrict.

use alloc::vec::Vec;

use crate::com::{Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::urlmon::{combine, eq_ci, local_path, scheme, urlmon_guid, wstr};
use crate::{thunk, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};

const URLZONE_LOCAL_MACHINE: u32 = 0;
const URLZONE_INTRANET: u32 = 1;
const URLZONE_INTERNET: u32 = 3;
const INET_E_DEFAULT_ACTION: u32 = 0x800c_0011;
const INSUFFICIENT_BUFFER: u32 = 0x8007_007a;

fn zone(url: &[u16]) -> u32 {
    let Some(p) = local_path(url) else {
        return match scheme(url) {
            Some(s) if eq_ci(s, "about") || eq_ci(s, "res") || eq_ci(s, "mk") || eq_ci(s, "ms-its") => URLZONE_LOCAL_MACHINE,
            _ => URLZONE_INTERNET,
        };
    };
    if p.starts_with(&[b'\\' as u16; 2]) { URLZONE_INTRANET } else { URLZONE_LOCAL_MACHINE }
}

/// Characters and a NUL into (`buf`, `n` characters); `len` gets the
/// number, without the NUL.
unsafe fn put(s: &[u16], buf: *mut u16, n: u32, len: *mut u32) -> u32 {
    let fits = !buf.is_null() && n as usize > s.len();
    unsafe {
        if !len.is_null() {
            len.write_unaligned(s.len() as u32 + !fits as u32);
        }
        if !fits {
            return S_FALSE;
        }
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    S_OK
}

// ---- The objects: each stateless and one of its kind ----

#[repr(C)]
struct Single(*const u32);
unsafe impl Sync for Single {}

extern "stdcall" fn one1(_this: usize) -> u32 {
    1
}

const IID_ISECURITYMANAGER: Guid = urlmon_guid(0x79ea_c9ee);
const IID_IZONEMANAGER: Guid = urlmon_guid(0x79ea_c9ef);
const IID_IINTERNETSESSION: Guid = urlmon_guid(0x79ea_c9e7);
/// IInternetSecurityManagerEx.
const IID_ISECURITYMANAGEREX: Guid = Guid { d1: 0xf164_edf1, d2: 0xcc7c, d3: 0x4f0d, d4: [0x9a, 0x34, 0x34, 0x22, 0x26, 0x25, 0xc3, 0x93] };
/// IInternetZoneManagerEx.
const IID_IZONEMANAGEREX: Guid = Guid { d1: 0xa4c2_3339, d2: 0x8e06, d3: 0x431e, d4: [0x9b, 0xf4, 0x7e, 0x71, 0x1c, 0x08, 0x56, 0x48] };
const IID_ICLASSFACTORY: Guid = Guid::ole(1);
const fn class_guid(d1: u32) -> Guid {
    Guid { d1, d2: 0x0ac9, d3: 0x11d1, d4: [0x89, 0x6c, 0x00, 0xc0, 0x4f, 0xb6, 0xbf, 0xc4] }
}
const CLSID_SECURITYMANAGER: Guid = class_guid(0x7b8a_2d94);
const CLSID_ZONEMANAGER: Guid = class_guid(0x7b8a_2d95);

unsafe fn query(this: usize, iid: *const Guid, o: *mut usize, has: &[Guid]) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let ok = *g == IID_IUNKNOWN || has.contains(g);
    unsafe { *o = if ok { this } else { 0 } };
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "stdcall" fn sm_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { query(this, iid, o, &[IID_ISECURITYMANAGER, IID_ISECURITYMANAGEREX]) }
}

extern "stdcall" fn sm_set_site(_this: usize, _site: usize) -> u32 {
    S_OK
}

unsafe extern "stdcall" fn sm_get_site(_this: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    S_OK
}

unsafe extern "stdcall" fn sm_zone(_this: usize, url: *const u16, o: *mut u32, _flags: u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    if url.is_null() {
        unsafe { *o = u32::MAX };
        return E_INVALIDARG;
    }
    unsafe { *o = zone(&wstr(url)) };
    S_OK
}

/// GetSecurityId: "scheme:host" and the zone, as Windows' bytes.
unsafe extern "stdcall" fn sm_id(_this: usize, url: *const u16, buf: *mut u8, n: *mut u32, _r: usize) -> u32 {
    if url.is_null() || n.is_null() {
        return E_INVALIDARG;
    }
    let u = unsafe { wstr(url) };
    let s = scheme(&u).map_or(b"file:".to_vec(), |s| s.iter().map(|&c| (c as u8).to_ascii_lowercase()).chain([b':']).collect::<Vec<u8>>());
    let mut id = s;
    if id != b"file:" {
        id.extend(host(&u).iter().map(|&c| (c as u8).to_ascii_lowercase()));
    }
    id.extend_from_slice(&zone(&u).to_le_bytes());
    unsafe {
        let room = *n as usize;
        *n = id.len() as u32;
        if buf.is_null() || room < id.len() {
            return INSUFFICIENT_BUFFER;
        }
        core::ptr::copy_nonoverlapping(id.as_ptr(), buf, id.len());
    }
    S_OK
}

/// ProcessUrlAction: URLPOLICY_ALLOW.
#[allow(clippy::too_many_arguments)]
unsafe extern "stdcall" fn sm_action(_this: usize, _url: usize, _action: u32, policy: *mut u32, n: u32, _ctx: usize, _nctx: u32, _flags: u32, _r: u32) -> u32 {
    if !policy.is_null() && n >= 4 {
        unsafe { *policy = 0 };
    }
    S_OK
}

#[allow(clippy::too_many_arguments)]
unsafe extern "stdcall" fn sm_action_ex(_this: usize, _url: usize, _action: u32, policy: *mut u32, n: u32, _ctx: usize, _nctx: u32, _flags: u32, _r: u32, out: *mut u32) -> u32 {
    unsafe {
        if !policy.is_null() && n >= 4 {
            *policy = 0;
        }
        if !out.is_null() {
            *out = 0;
        }
    }
    S_OK
}

#[allow(clippy::too_many_arguments)]
extern "stdcall" fn sm_custom(_this: usize, _url: usize, _key: usize, _pp: usize, _pn: usize, _ctx: usize, _n: u32, _r: u32) -> u32 {
    INET_E_DEFAULT_ACTION
}

extern "stdcall" fn no4(_this: usize, _a: u32, _b: usize, _c: u32) -> u32 {
    E_NOTIMPL
}

thunk!(__us_one, one1, 1);
thunk!(__sm_query, sm_query, 3);
thunk!(__sm_set_site, sm_set_site, 2);
thunk!(__sm_get_site, sm_get_site, 2);
thunk!(__sm_zone, sm_zone, 4);
thunk!(__sm_id, sm_id, 5);
thunk!(__sm_action, sm_action, 9);
thunk!(__sm_custom, sm_custom, 8);
thunk!(__us_no4a, no4, 4);
thunk!(__us_no4b, no4, 4);
thunk!(__sm_action_ex, sm_action_ex, 10);

static SM_VTBL: Vtbl<12> = Vtbl([__sm_query, __us_one, __us_one, __sm_set_site, __sm_get_site, __sm_zone, __sm_id, __sm_action, __sm_custom, __us_no4a, __us_no4b, __sm_action_ex]);
static SM: Single = Single(&SM_VTBL as *const _ as *const u32);

// ---- IInternetZoneManager ----

unsafe extern "stdcall" fn zm_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { query(this, iid, o, &[IID_IZONEMANAGER, IID_IZONEMANAGEREX]) }
}

/// GetZoneAttributes: ZONEATTRIBUTES (cbSize, the name, a description,
/// an icon's path, levels, flags).
unsafe extern "stdcall" fn zm_attrs(_this: usize, z: u32, p: *mut u8) -> u32 {
    let name = match z {
        0 => "My Computer",
        1 => "Local intranet",
        2 => "Trusted sites",
        3 => "Internet",
        4 => "Restricted sites",
        _ => return E_INVALIDARG,
    };
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        core::ptr::write_bytes(p.add(4), 0, 520 + 400 + 520 + 16);
        for at in [4, 524] {
            for (i, c) in name.encode_utf16().enumerate() {
                (p.add(at + i * 2) as *mut u16).write_unaligned(c);
            }
        }
    }
    S_OK
}

extern "stdcall" fn zm_set_attrs(_this: usize, _z: u32, _p: usize) -> u32 {
    S_OK
}

extern "stdcall" fn zm_policy6(_this: usize, _z: u32, _key: usize, _a: usize, _b: usize, _reg: u32) -> u32 {
    E_NOTIMPL
}

/// GetZoneActionPolicy: allowed.
unsafe extern "stdcall" fn zm_action(_this: usize, _z: u32, _action: u32, p: *mut u32, n: u32, _reg: u32) -> u32 {
    if !p.is_null() && n >= 4 {
        unsafe { *p = 0 };
    }
    S_OK
}

extern "stdcall" fn zm_set_action(_this: usize, _z: u32, _action: u32, _p: usize, _n: u32, _reg: u32) -> u32 {
    S_OK
}

#[allow(clippy::too_many_arguments)]
extern "stdcall" fn zm_prompt(_this: u32, _a: u32, _b: u32, _c: u32, _d: u32, _e: u32, _f: u32, _g: u32) -> u32 {
    E_NOTIMPL
}

/// CreateZoneEnumerator(enumerator, count, flags): the five zones.
unsafe extern "stdcall" fn zm_enum(_this: usize, e: *mut u32, n: *mut u32, _flags: u32) -> u32 {
    unsafe {
        if !e.is_null() {
            *e = 1;
        }
        if !n.is_null() {
            *n = 5;
        }
    }
    S_OK
}

unsafe extern "stdcall" fn zm_at(_this: usize, _e: u32, i: u32, z: *mut u32) -> u32 {
    if i > 4 || z.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *z = i };
    S_OK
}

extern "stdcall" fn zm_destroy(_this: usize, _e: u32) -> u32 {
    S_OK
}

extern "stdcall" fn zm_copy(_this: usize, _a: u32, _b: u32, _c: u32) -> u32 {
    E_NOTIMPL
}

thunk!(__zm_query, zm_query, 3);
thunk!(__zm_attrs, zm_attrs, 3);
thunk!(__zm_set_attrs, zm_set_attrs, 3);
thunk!(__zm_policy_g, zm_policy6, 6);
thunk!(__zm_policy_s, zm_policy6, 6);
thunk!(__zm_action, zm_action, 6);
thunk!(__zm_set_action, zm_set_action, 6);
thunk!(__zm_prompt, zm_prompt, 8);
thunk!(__zm_enum, zm_enum, 4);
thunk!(__zm_at, zm_at, 4);
thunk!(__zm_destroy, zm_destroy, 2);
thunk!(__zm_copy, zm_copy, 4);

static ZM_VTBL: Vtbl<15> = Vtbl([
    __zm_query, __us_one, __us_one, __zm_attrs, __zm_set_attrs, __zm_policy_g, __zm_policy_s, __zm_action, __zm_set_action, __zm_prompt, __zm_prompt, __zm_enum, __zm_at, __zm_destroy, __zm_copy,
]);
static ZM: Single = Single(&ZM_VTBL as *const _ as *const u32);

// ---- IInternetSession: name spaces and filters are taken and unused ----

unsafe extern "stdcall" fn is_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { query(this, iid, o, &[IID_IINTERNETSESSION]) }
}
extern "stdcall" fn is_register7(_t: usize, _a: usize, _b: usize, _c: usize, _d: u32, _e: usize, _f: u32) -> u32 {
    S_OK
}
extern "stdcall" fn is_unregister3(_t: usize, _a: usize, _b: usize) -> u32 {
    S_OK
}
extern "stdcall" fn is_register4(_t: usize, _a: usize, _b: usize, _c: usize) -> u32 {
    S_OK
}
extern "stdcall" fn is_create(_t: usize, _a: usize, _b: usize, _c: usize, _d: usize, _e: usize, _f: u32) -> u32 {
    E_NOTIMPL
}
extern "stdcall" fn is_option(_t: usize, _a: u32, _b: usize, _c: usize, _d: u32) -> u32 {
    E_NOTIMPL
}
thunk!(__is_query, is_query, 3);
thunk!(__is_reg_ns, is_register7, 7);
thunk!(__is_unreg_ns, is_unregister3, 3);
thunk!(__is_reg_mime, is_register4, 4);
thunk!(__is_unreg_mime, is_unregister3, 3);
thunk!(__is_create, is_create, 7);
thunk!(__is_option, is_option, 5);
static IS_VTBL: Vtbl<10> = Vtbl([__is_query, __us_one, __us_one, __is_reg_ns, __is_unreg_ns, __is_reg_mime, __is_unreg_mime, __is_create, __is_option, __is_option]);
static SESSION: Single = Single(&IS_VTBL as *const _ as *const u32);

// ---- Their class objects ----

unsafe extern "stdcall" fn cf_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    unsafe { query(this, iid, o, &[IID_ICLASSFACTORY]) }
}
unsafe extern "stdcall" fn cf_create(this: usize, outer: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if outer != 0 {
        return 0x8004_0110; // CLASS_E_NOAGGREGATION
    }
    let p = if this == &SM_CLASS as *const _ as usize { &SM } else { &ZM };
    unsafe { crate::call_method(p as *const _ as usize, 0, &[iid as usize, o as usize]) }
}
extern "stdcall" fn cf_lock(_this: usize, _on: u32) -> u32 {
    S_OK
}
thunk!(__us_cf_query, cf_query, 3);
thunk!(__us_cf_create, cf_create, 4);
thunk!(__us_cf_lock, cf_lock, 2);
static CF_VTBL: Vtbl<5> = Vtbl([__us_cf_query, __us_one, __us_one, __us_cf_create, __us_cf_lock]);
static SM_CLASS: Single = Single(&CF_VTBL as *const _ as *const u32);
static ZM_CLASS: Single = Single(&CF_VTBL as *const _ as *const u32);

/// The class objects CoGetClassObject finds here, not in the registry.
pub fn class(g: &Guid) -> Option<usize> {
    if *g == CLSID_SECURITYMANAGER {
        Some(&SM_CLASS as *const _ as usize)
    } else if *g == CLSID_ZONEMANAGER {
        Some(&ZM_CLASS as *const _ as usize)
    } else {
        crate::inproc::class(g)
    }
}

unsafe fn give(o: *mut usize, p: &'static Single) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = p as *const _ as usize };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetCreateSecurityManager(_sp: usize, o: *mut usize, _r: u32) -> u32 {
    unsafe { give(o, &SM) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetCreateZoneManager(_sp: usize, o: *mut usize, _r: u32) -> u32 {
    unsafe { give(o, &ZM) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetGetSession(_mode: u32, o: *mut usize, _r: u32) -> u32 {
    unsafe { give(o, &SESSION) }
}

// ---- URLs ----

/// The host of scheme://user@host:port/...
fn host(u: &[u16]) -> &[u16] {
    let Some(s) = scheme(u) else { return &[] };
    let r = &u[s.len() + 1..];
    let slash = |c: u16| c == b'/' as u16 || c == b'\\' as u16;
    if r.len() < 2 || !slash(r[0]) || !slash(r[1]) {
        return &[];
    }
    let r = &r[2..];
    let r = &r[..r.iter().position(|&c| slash(c) || c == b'?' as u16 || c == b'#' as u16).unwrap_or(r.len())];
    let r = &r[r.iter().position(|&c| c == b'@' as u16).map_or(0, |i| i + 1)..];
    &r[..r.iter().position(|&c| c == b':' as u16).unwrap_or(r.len())]
}

/// A path as a file: URL.
fn url_of_path(p: &[u16]) -> Vec<u16> {
    let mut v: Vec<u16> = if p.starts_with(&[b'\\' as u16; 2]) { "file:" } else { "file:///" }.encode_utf16().collect();
    for &c in p {
        match c {
            0x5c => v.push(0x2f),
            0x20 | 0x23 | 0x25 => v.extend(alloc::format!("%{c:02X}").encode_utf16()),
            _ => v.push(c),
        }
    }
    v
}

/// CoInternetParseUrl(url, action, flags, result, chars, length,
/// reserved).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetParseUrl(url: *const u16, action: u32, _flags: u32, buf: *mut u16, n: u32, len: *mut u32, _r: u32) -> u32 {
    if url.is_null() || n == 0 || buf.is_null() {
        return E_INVALIDARG;
    }
    let u = unsafe { wstr(url) };
    let r = match action {
        // CANONICALIZE, FRIENDLY, ROOTDOCUMENT, DOCUMENT, ENCODE, DECODE.
        1 | 2 | 4 | 12 | 13 => {
            if scheme(&u).is_none() && local_path(&u).is_some_and(|p| p.get(1) == Some(&(b':' as u16)) || p.starts_with(&[b'\\' as u16; 2])) { url_of_path(&u) } else { u }
        }
        // SECURITY_URL, SECURITY_DOMAIN.
        3 | 17 => u,
        5 => {
            let cut = u.iter().position(|&c| c == b'#' as u16).unwrap_or(u.len());
            u[..cut].to_vec()
        }
        6 => match u.iter().position(|&c| c == b'#' as u16) {
            Some(i) => u[i..].to_vec(),
            None => Vec::new(),
        },
        // PATH_FROM_URL, URL_FROM_PATH, MIME, SERVER, SCHEMA, SITE,
        // DOMAIN, LOCATION.
        8 => match local_path(&u) {
            Some(p) => p,
            None => return E_INVALIDARG,
        },
        9 => url_of_path(&u),
        14 | 16 => match scheme(&u) {
            Some(_) if !host(&u).is_empty() => host(&u).to_vec(),
            _ => return E_INVALIDARG,
        },
        15 => host(&u).to_vec(),
        _ => return E_NOTIMPL,
    };
    unsafe { put(&r, buf, n, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetGetSecurityUrl(url: *const u16, o: *mut usize, _action: u32, _r: u32) -> u32 {
    if url.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let u = unsafe { wstr(url) };
    let p = crate::com::CoTaskMemAlloc(((u.len() as u32 + 1) * 2) as usize) as *mut u16;
    unsafe {
        *o = p as usize;
        put(&u, p, u.len() as u32 + 1, core::ptr::null_mut())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetCombineUrl(base: *const u16, rel: *const u16, _flags: u32, buf: *mut u16, n: u32, len: *mut u32, _r: u32) -> u32 {
    if base.is_null() || rel.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(&combine(&wstr(base), &wstr(rel)), buf, n, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetCompareUrl(a: *const u16, b: *const u16, _flags: u32) -> u32 {
    if a.is_null() || b.is_null() {
        return E_INVALIDARG;
    }
    let low = |p| unsafe { wstr(p) }.iter().map(|&c| if c < 128 { (c as u8).to_ascii_lowercase() as u16 } else { c }).collect::<Vec<u16>>();
    if low(a) == low(b) { S_OK } else { S_FALSE }
}

/// CoInternetQueryInfo(url, option, ...): a DWORD answer.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoInternetQueryInfo(url: *const u16, option: u32, _flags: u32, buf: *mut u32, n: u32, len: *mut u32, _r: u32) -> u32 {
    if url.is_null() || buf.is_null() || n < 4 {
        return E_INVALIDARG;
    }
    let local = local_path(&unsafe { wstr(url) }).is_some();
    let v = match option {
        // QUERY_USES_NETWORK, QUERY_IS_CACHED, QUERY_USES_CACHE,
        // QUERY_IS_SECURE, QUERY_IS_SAFE...
        7 => !local as u32,
        8 | 9 => local as u32,
        11..=14 => 0,
        _ => return E_NOTIMPL,
    };
    unsafe {
        *buf = v;
        if !len.is_null() {
            *len = 4;
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInternetSetFeatureEnabled(_feature: u32, _flags: u32, _on: i32) -> u32 {
    S_OK
}

/// No feature control is on.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInternetIsFeatureEnabled(_feature: u32, _flags: u32) -> u32 {
    S_FALSE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInternetIsFeatureEnabledForUrl(_feature: u32, _flags: u32, _url: usize, _mgr: usize) -> u32 {
    S_FALSE
}

/// IsAsyncMoniker: URL monikers are.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsAsyncMoniker(m: usize) -> u32 {
    if m == 0 {
        return E_INVALIDARG;
    }
    let (iid, mut p) = (urlmon_guid(0x79ea_c9d3), 0u32);
    if unsafe { crate::call_method(m, 0, &[&iid as *const Guid as usize, &mut p as *mut u32 as usize]) } != S_OK || p == 0 {
        return S_FALSE;
    }
    unsafe { crate::call_method(p as usize, 2, &[]) };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInternetIsFeatureZoneElevationEnabled(_from: usize, _to: usize, _mgr: usize, _flags: u32) -> u32 {
    S_FALSE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ObtainUserAgentString(_opt: u32, buf: *mut u8, n: *mut u32) -> u32 {
    const UA: &[u8] = b"Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)\0";
    if n.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let room = *n as usize;
        *n = UA.len() as u32;
        if buf.is_null() || room < UA.len() {
            return crate::E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(UA.as_ptr(), buf, UA.len());
    }
    S_OK
}

// ---- What a file is ----

/// The types Windows' urlmon tells by a file's first bytes.
fn sniff(d: &[u8]) -> Option<&'static str> {
    let at = |s: &[u8]| d.starts_with(s);
    if at(b"GIF87a") || at(b"GIF89a") {
        return Some("image/gif");
    }
    if at(&[0xff, 0xd8]) {
        return Some("image/pjpeg");
    }
    if at(b"\x89PNG\r\n\x1a\n") {
        return Some("image/x-png");
    }
    if at(b"BM") && d.len() > 14 {
        return Some("image/bmp");
    }
    if at(b"II*\0") || at(b"MM\0*") {
        return Some("image/tiff");
    }
    if at(&[0xd7, 0xcd, 0xc6, 0x9a]) {
        return Some("image/x-wmf");
    }
    if at(b"%PDF") {
        return Some("application/pdf");
    }
    if at(b"PK\x03\x04") {
        return Some("application/x-zip-compressed");
    }
    if at(&[0x1f, 0x8b]) {
        return Some("application/x-gzip-compressed");
    }
    if at(b"MZ") {
        return Some("application/x-msdownload");
    }
    if at(b"RIFF") && d.get(8..12) == Some(b"WAVE") {
        return Some("audio/wav");
    }
    if at(b"{\\rtf") {
        return Some("text/richtext");
    }
    if at(b"%!") {
        return Some("application/postscript");
    }
    let low: Vec<u8> = d.iter().take(256).map(|c| c.to_ascii_lowercase()).collect();
    if low.starts_with(b"<?xml") {
        return Some("text/xml");
    }
    [&b"<html"[..], b"<head", b"<body", b"<title", b"<script", b"<!doctype html"].iter().any(|t| low.windows(t.len()).any(|w| w == *t)).then_some("text/html")
}

/// The types of well-known extensions (Windows reads them from HKCR).
const BY_EXT: [(&str, &str); 24] = [
    ("xaml", "application/xaml+xml"),
    ("baml", "application/baml+xml"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("txt", "text/plain"),
    ("css", "text/css"),
    ("js", "application/x-javascript"),
    ("xml", "text/xml"),
    ("xsl", "text/xml"),
    ("gif", "image/gif"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("jpe", "image/jpeg"),
    ("png", "image/png"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("ico", "image/x-icon"),
    ("cur", "image/x-icon"),
    ("wav", "audio/wav"),
    ("pdf", "application/pdf"),
    ("zip", "application/x-zip-compressed"),
    ("exe", "application/x-msdownload"),
    ("dll", "application/x-msdownload"),
];

/// FindMimeFromData(context, url, data, size, proposed, flags, type,
/// reserved): by its bytes, else as proposed, else by its extension, else
/// text or not.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn FindMimeFromData(_bc: usize, url: *const u16, data: *const u8, n: u32, proposed: *const u16, _flags: u32, o: *mut usize, _r: u32) -> u32 {
    if o.is_null() || (url.is_null() && data.is_null()) {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let d = if data.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(data, n as usize) } };
    let says = unsafe { wstr(proposed) };
    let vague = says.is_empty() || ["text/plain", "application/octet-stream", "unknown/unknown"].iter().any(|t| eq_ci(&says, t));
    let found: Vec<u16> = if let Some(t) = vague.then(|| sniff(d)).flatten() {
        t.encode_utf16().collect()
    } else if !vague {
        says
    } else {
        let u = unsafe { wstr(url) };
        let end = u.iter().position(|&c| c == b'?' as u16 || c == b'#' as u16).unwrap_or(u.len());
        let ext = u[..end].iter().rposition(|&c| c == b'.' as u16).map(|i| &u[i + 1..end]);
        match ext.and_then(|e| BY_EXT.iter().find(|t| eq_ci(e, t.0))) {
            Some(t) => t.1.encode_utf16().collect(),
            None if !says.is_empty() => says,
            None if d.is_empty() => return 0x8007_0002,
            None => {
                let binary = d.iter().take(256).any(|&c| c < 0x20 && !matches!(c, 7..=13 | 0x1b));
                if binary { "application/octet-stream" } else { "text/plain" }.encode_utf16().collect()
            }
        }
    };
    let p = crate::com::CoTaskMemAlloc(((found.len() as u32 + 1) * 2) as usize) as *mut u16;
    if p.is_null() {
        return crate::E_OUTOFMEMORY;
    }
    unsafe {
        put(&found, p, found.len() as u32 + 1, core::ptr::null_mut());
        *o = p as usize;
    }
    S_OK
}
