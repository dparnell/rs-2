//! SHLWAPI's URL calls (crates/winurl), and the associations of files'
//! types (AssocQueryString). The A forms convert to and from the W ones.

use alloc::vec::Vec;

use crate::slice;

const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_FAIL: u32 = 0x8000_4005;
const E_POINTER: u32 = 0x8000_4003;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
/// ERROR_NO_ASSOCIATION
const NO_ASSOCIATION: u32 = 0x8007_0483;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(page: u32, flags: u32, src: *const u16, n: i32, dst: *mut u8, size: i32, default: *const u8, used: *mut i32) -> i32;
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
}

unsafe fn wide(p: *const u8) -> Vec<u16> {
    let s = unsafe { slice(p) };
    let mut w = alloc::vec![0u16; s.len()];
    if !s.is_empty() {
        unsafe { MultiByteToWideChar(0, 0, s.as_ptr(), s.len() as i32, w.as_mut_ptr(), w.len() as i32) };
    }
    w
}

fn narrow(w: &[u16]) -> Vec<u8> {
    let mut b = alloc::vec![0u8; w.len()];
    if !w.is_empty() {
        unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, b.as_mut_ptr(), b.len() as i32, core::ptr::null(), core::ptr::null_mut()) };
    }
    b
}

/// The result: its length, or the room needed (with the NUL) and
/// E_POINTER for too little.
unsafe fn give<T: crate::Ch>(s: &[T], out: *mut T, n: *mut u32) -> u32 {
    if n.is_null() || out.is_null() && unsafe { *n } != 0 {
        return E_INVALIDARG;
    }
    unsafe {
        if crate::put(s, out, *n as usize) {
            *n = s.len() as u32;
            return S_OK;
        }
        *n = s.len() as u32 + 1;
    }
    E_POINTER
}

/// An A and a W form of a call that makes a text: `(args) => Result<text>`.
macro_rules! texts {
    ($a:ident, $w:ident, |$($arg:ident),+ ; $($num:ident),*| $f:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $a($($arg: *const u8,)+ out: *mut u8, n: *mut u32, $($num: u32),*) -> u32 {
            let f: fn($(texts!(@t $arg),)+ $(texts!(@n $num)),*) -> Result<Vec<u16>, u32> = $f;
            match f($(&unsafe { wide($arg) },)+ $($num),*) {
                Ok(v) => unsafe { give(&narrow(&v), out, n) },
                Err(e) => e,
            }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $w($($arg: *const u16,)+ out: *mut u16, n: *mut u32, $($num: u32),*) -> u32 {
            let f: fn($(texts!(@t $arg),)+ $(texts!(@n $num)),*) -> Result<Vec<u16>, u32> = $f;
            match f($(unsafe { slice($arg) },)+ $($num),*) {
                Ok(v) => unsafe { give(&v, out, n) },
                Err(e) => e,
            }
        }
    };
    (@t $x:ident) => { &[u16] };
    (@n $x:ident) => { u32 };
}

texts!(UrlCanonicalizeA, UrlCanonicalizeW, |url; flags| |u, f| Ok(winurl::canonicalize(u, f)));
texts!(UrlCombineA, UrlCombineW, |base, rel; flags| |b, r, f| Ok(winurl::combine(b, r, f)));
texts!(UrlEscapeA, UrlEscapeW, |url; flags| |u, f| Ok(winurl::escape(u, f)));
texts!(UrlCreateFromPathA, UrlCreateFromPathW_, |path; res| |p, _| Ok(winurl::from_path(p)));
texts!(PathCreateFromUrlA, PathCreateFromUrlW, |url; res| |u, _| winurl::path_of(u).ok_or(E_INVALIDARG));
texts!(UrlGetPartA, UrlGetPartW, |url; part, flags| part_of);

/// UrlCreateFromPath: S_FALSE and the same for what is a URL already.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlCreateFromPathW(path: *const u16, out: *mut u16, n: *mut u32, res: u32) -> u32 {
    let p = unsafe { slice(path) };
    if winurl::scheme(p).is_some() {
        return match unsafe { give(p, out, n) } {
            S_OK => S_FALSE,
            e => e,
        };
    }
    unsafe { UrlCreateFromPathW_(path, out, n, res) }
}

/// UrlGetPart: scheme 1, host 2, user 3, password 4, port 5, query 6;
/// URL_PARTFLAG_KEEPSCHEME 1.
fn part_of(u: &[u16], part: u32, flags: u32) -> Result<Vec<u16>, u32> {
    let p = winurl::parts(u).ok_or(E_INVALIDARG)?;
    let r = match part {
        1 => return Ok(u[p.scheme].to_vec()),
        2 => p.host,
        3 => p.user,
        4 => p.password,
        5 => p.port,
        6 => p.query,
        _ => return Err(E_INVALIDARG),
    };
    let mut v = Vec::new();
    if flags & 1 != 0 {
        v.extend_from_slice(&u[..p.scheme.end + 1]);
    }
    match r {
        Some(r) => v.extend_from_slice(&u[r]),
        None if part == 2 => return Err(S_FALSE),
        None => {}
    }
    Ok(v)
}

/// URL_UNESCAPE_INPLACE
const INPLACE: u32 = 0x10_0000;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlUnescapeW(url: *mut u16, out: *mut u16, n: *mut u32, flags: u32) -> u32 {
    let u = unsafe { slice(url) };
    let v = winurl::unescape(u, flags);
    if flags & INPLACE != 0 {
        unsafe { crate::put(&v, url, u.len() + 1) };
        return S_OK;
    }
    unsafe { give(&v, out, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlUnescapeA(url: *mut u8, out: *mut u8, n: *mut u32, flags: u32) -> u32 {
    let room = unsafe { crate::len(url) } + 1;
    let v = narrow(&winurl::unescape(&unsafe { wide(url) }, flags));
    if flags & INPLACE != 0 {
        unsafe { crate::put(&v, url, room) };
        return S_OK;
    }
    unsafe { give(&v, out, n) }
}

/// UrlIs: a URL 0, opaque 1, no history 2, a file's 3, appliable 4, a
/// directory 5, with a query 6.
fn url_is(u: &[u16], what: u32) -> bool {
    let Some(p) = winurl::parts(u) else { return false };
    let scheme = winurl::scheme_number(&u[p.scheme.clone()]);
    let path = &u[p.path.clone()];
    match what {
        0 => true,
        // mailto, shell, javascript, vbscript, about
        1 => p.host.is_none() && scheme != 9,
        2 => matches!(scheme, 4 | 5 | 12 | 13 | 15 | 16 | 17),
        3 => scheme == 9,
        4 => scheme != 0,
        5 => matches!(path.last(), Some(&0x2f) | Some(&0x5c)),
        6 => p.query.is_some_and(|q| !q.is_empty()),
        _ => false,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsW(url: *const u16, what: u32) -> i32 {
    url_is(unsafe { slice(url) }, what) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsA(url: *const u8, what: u32) -> i32 {
    url_is(&unsafe { wide(url) }, what) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsOpaqueW(url: *const u16) -> i32 {
    unsafe { UrlIsW(url, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsOpaqueA(url: *const u8) -> i32 {
    unsafe { UrlIsA(url, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsNoHistoryW(url: *const u16) -> i32 {
    unsafe { UrlIsW(url, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlIsNoHistoryA(url: *const u8) -> i32 {
    unsafe { UrlIsA(url, 2) }
}

/// UrlCompare: canonical forms, a trailing slash not counted if asked.
fn compare(a: &[u16], b: &[u16], ignore_slash: i32) -> i32 {
    let f = |u: &[u16]| {
        let mut v = winurl::canonicalize(&winurl::unescape(u, 0), 0);
        if ignore_slash != 0 && v.last() == Some(&0x2f) {
            v.pop();
        }
        v
    };
    match f(a).cmp(&f(b)) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlCompareW(a: *const u16, b: *const u16, ignore_slash: i32) -> i32 {
    compare(unsafe { slice(a) }, unsafe { slice(b) }, ignore_slash)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlCompareA(a: *const u8, b: *const u8, ignore_slash: i32) -> i32 {
    compare(&unsafe { wide(a) }, &unsafe { wide(b) }, ignore_slash)
}

/// UrlGetLocation: the fragment, in a URL that is not a file's.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UrlGetLocationW(url: *const u16) -> usize {
    let u = unsafe { slice(url) };
    match winurl::parts(u) {
        Some(p) if winurl::scheme_number(&u[p.scheme.clone()]) != 9 => p.fragment.map_or(0, |f| url as usize + (f.start - 1) * 2),
        _ => 0,
    }
}

/// ParseURL (ordinals 1 and 2): PARSEDURL { size, scheme, its length,
/// the rest, its length, the scheme's number }.
unsafe fn parse(u: &[u16], base: usize, width: usize, out: *mut u32) -> u32 {
    unsafe {
        if out.is_null() || *out as usize != 4 + 5 * crate::W - crate::at(0, 4) {
            return E_INVALIDARG;
        }
        let Some(n) = winurl::scheme(u) else {
            // URL_E_INVALID_SYNTAX
            return 0x8004_1001;
        };
        let word = |i: usize, v: usize| (out as *mut usize).add(i).write_unaligned(v);
        word(1, base);
        word(2, n);
        word(3, base + (n + 1) * width);
        // In Win64 the last two share a word.
        out.add(crate::W).write((u.len() - n - 1) as u32);
        out.add(crate::W + 1).write(winurl::scheme_number(&u[..n]));
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ParseURLW(url: *const u16, out: *mut u32) -> u32 {
    unsafe { parse(slice(url), url as usize, 2, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ParseURLA(url: *const u8, out: *mut u32) -> u32 {
    unsafe { parse(&wide(url), url as usize, 1, out) }
}

// ---- Strings for COM ----

/// CoTaskMemAlloc, found when first wanted: W32OLE is not loaded for
/// everyone who uses SHLWAPI.
unsafe fn task_alloc(n: usize) -> *mut u8 {
    let f = unsafe { GetProcAddress(LoadLibraryA(b"OLE32\0".as_ptr()), b"CoTaskMemAlloc\0".as_ptr()) };
    if f == 0 {
        return core::ptr::null_mut();
    }
    let f: extern "stdcall" fn(usize) -> *mut u8 = unsafe { core::mem::transmute(f) };
    f(n)
}

unsafe fn dup(s: &[u16], out: *mut *mut u16) -> u32 {
    unsafe {
        let p = task_alloc(2 * s.len() + 2) as *mut u16;
        *out = p;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        crate::put(s, p, s.len() + 1);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHStrDupW(s: *const u16, out: *mut *mut u16) -> u32 {
    unsafe {
        *out = core::ptr::null_mut();
        if s.is_null() { E_INVALIDARG } else { dup(slice(s), out) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHStrDupA(s: *const u8, out: *mut *mut u16) -> u32 {
    unsafe {
        *out = core::ptr::null_mut();
        if s.is_null() { E_INVALIDARG } else { dup(&wide(s), out) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrPBrkW(s: *const u16, set: *const u16) -> *const u16 {
    let set = unsafe { slice(set) };
    match unsafe { slice(s) }.iter().position(|c| set.contains(c)) {
        Some(i) => unsafe { s.add(i) },
        None => core::ptr::null(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrPBrkA(s: *const u8, set: *const u8) -> *const u8 {
    let set = unsafe { slice(set) };
    match unsafe { slice(s) }.iter().position(|c| set.contains(c)) {
        Some(i) => unsafe { s.add(i) },
        None => core::ptr::null(),
    }
}

/// PathCompactPathEx: a path in `n` characters (with the NUL), "..."
/// standing for what is left out in its middle.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathCompactPathExW(out: *mut u16, path: *const u16, n: u32, _flags: u32) -> i32 {
    let (p, n) = (unsafe { slice(path) }, n as usize);
    if n == 0 || out.is_null() {
        return 0;
    }
    if p.len() < n {
        return unsafe { crate::put(p, out, n) } as i32;
    }
    let dots = [b'.' as u16; 3];
    let name = p.iter().rposition(|&c| c == 0x5c || c == 0x2f).unwrap_or(0);
    let tail = &p[name..];
    let room = n - 1;
    let mut v = Vec::new();
    if tail.len() + 3 <= room {
        v.extend_from_slice(&p[..(room - 3 - tail.len()).min(name)]);
        v.extend(dots);
        v.extend_from_slice(tail);
    } else if room > 7 {
        v.extend(dots);
        v.extend_from_slice(&tail[..room - 6]);
        v.extend(dots);
    } else {
        v.extend(dots.iter().take(room));
    }
    unsafe { crate::put(&v, out, n) as i32 }
}

// ---- Associations ----

fn z(s: &[u16]) -> Vec<u16> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// HKEY_CLASSES_ROOT\KEY's default value, or a named one.
fn class_value(key: &[u16], name: Option<&str>) -> Option<Vec<u16>> {
    let k = z(key);
    let name: Option<Vec<u16>> = name.map(|n| n.encode_utf16().chain([0]).collect());
    let mut buf = alloc::vec![0u16; 1024];
    let mut n = 2048u32;
    let rc = unsafe { crate::reg::SHGetValueW(0x8000_0000, k.as_ptr(), name.as_ref().map_or(core::ptr::null(), |v| v.as_ptr()), core::ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut n) };
    if rc != 0 {
        return None;
    }
    buf.truncate(n as usize / 2);
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(end);
    Some(buf)
}

fn join(parts: &[&[u16]]) -> Vec<u16> {
    let mut v = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            v.push(0x5c);
        }
        v.extend_from_slice(p);
    }
    v
}

fn assoc(what: u32, of: &[u16], verb: &[u16]) -> Option<Vec<u16>> {
    let ext = of.first() == Some(&0x2e);
    let class = if ext { class_value(of, None)? } else { of.to_vec() };
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let (shell, command) = (w("shell"), w("command"));
    let expand = |v: Vec<u16>| {
        let mut b = alloc::vec![0u16; 1024];
        let n = unsafe { ExpandEnvironmentStringsW(z(&v).as_ptr(), b.as_mut_ptr(), 1024) };
        b.truncate((n as usize).saturating_sub(1));
        b
    };
    let cmd = || {
        let verb = if verb.is_empty() {
            class_value(&join(&[&class, &shell]), None).filter(|v| !v.is_empty()).unwrap_or_else(|| w("open"))
        } else {
            verb.to_vec()
        };
        class_value(&join(&[&class, &shell, &verb, &command]), None).map(expand)
    };
    match what {
        // ASSOCSTR_COMMAND, EXECUTABLE, FRIENDLYDOCNAME
        1 => cmd(),
        2 | 4 => {
            let c = cmd()?;
            let path = if c.first() == Some(&0x22) {
                c[1..].split(|&x| x == 0x22).next()?.to_vec()
            } else {
                c.split(|&x| x == 0x20).next()?.to_vec()
            };
            Some(if what == 4 { path.rsplit(|&x| x == 0x5c).next()?.to_vec() } else { path })
        }
        3 => class_value(&class, None),
        // ASSOCSTR_CONTENTTYPE, DEFAULTICON
        14 => class_value(of, Some("Content Type")),
        15 => class_value(&join(&[&class, &w("DefaultIcon")]), None).map(expand),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AssocQueryStringW(_flags: u32, what: u32, of: *const u16, extra: *const u16, out: *mut u16, n: *mut u32) -> u32 {
    let Some(v) = (unsafe { assoc(what, slice(of), slice(extra)) }) else { return NO_ASSOCIATION };
    if n.is_null() {
        return E_FAIL;
    }
    // (The length here counts the NUL, and no buffer is a question.)
    unsafe {
        let room = n.replace(v.len() as u32 + 1);
        if out.is_null() {
            return S_FALSE;
        }
        if crate::put(&v, out, room as usize) { S_OK } else { E_POINTER }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AssocQueryStringA(_flags: u32, what: u32, of: *const u8, extra: *const u8, out: *mut u8, n: *mut u32) -> u32 {
    let Some(v) = (unsafe { assoc(what, &wide(of), &wide(extra)) }) else { return NO_ASSOCIATION };
    if n.is_null() {
        return E_FAIL;
    }
    unsafe {
        let room = n.replace(v.len() as u32 + 1);
        if out.is_null() {
            return S_FALSE;
        }
        if crate::put(&narrow(&v), out, room as usize) { S_OK } else { E_POINTER }
    }
}
