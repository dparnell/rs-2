//! INI files: GetPrivateProfileString and friends, and the WIN.INI
//! forms (GetProfileString...). A file name without a directory is in the
//! Windows directory (misc.rs). Each call reads the file and, for a
//! write, writes it back whole; section and key names compare without
//! case, as on Windows.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::{Global, cstr, put_str, z, FALSE, TRUE};

fn path_of(file: &[u8]) -> Vec<u8> {
    if file.iter().any(|&c| c == b'\\' || c == b'/' || c == b':') {
        return file.to_vec();
    }
    let mut p = crate::misc::windows_dir();
    p.push(b'\\');
    p.extend_from_slice(file);
    p
}

fn read_file(path: &[u8]) -> Vec<u8> {
    let p = z(path);
    // GENERIC_READ, share read and write, OPEN_EXISTING.
    let h = unsafe { crate::file::CreateFileA(p.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h == crate::handles::INVALID_HANDLE_VALUE as usize {
        return Vec::new();
    }
    let n = unsafe { crate::file::GetFileSize(h as u32, core::ptr::null_mut()) };
    let mut b = alloc::vec![0u8; if n == 0xffff_ffff { 0 } else { n as usize }];
    let mut got = 0u32;
    unsafe { crate::file::ReadFile(h as u32, b.as_mut_ptr(), b.len() as u32, &mut got, 0) };
    b.truncate(got as usize);
    crate::handles::CloseHandle(h as u32);
    b
}

/// The text of a file of UTF-16 (with its mark), which Windows NT reads
/// as well; none for another.
fn utf16(data: &[u8]) -> Option<Vec<u8>> {
    let t = data.strip_prefix(b"\xff\xfe")?;
    let w: Vec<u16> = t.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Some(crate::text::from_wide(&w))
}

/// The lines of a file, and whether it is UTF-16. The last big one read
/// is kept while its time and size stay (Visual Studio's setup asks
/// thousands of times for values of one of 170 KB).
fn lines_of(path: &[u8]) -> (Arc<Vec<Line>>, bool) {
    struct Last {
        path: Vec<u8>,
        status: [u8; 16],
        lines: Arc<Vec<Line>>,
        wide: bool,
    }
    static LAST: Global<Option<Last>> = Global::new(None);
    let now = crate::file::path_status(path).map_or([0; 16], |b| b[8..].try_into().unwrap());
    let big = u32::from_le_bytes([now[4], now[5], now[6], now[7]]) >= 0x4000;
    if big && let Some(r) = LAST.with(|l| l.as_ref().filter(|l| l.path == path && l.status == now).map(|l| (l.lines.clone(), l.wide))) {
        return r;
    }
    let data = read_file(path);
    let text = utf16(&data);
    let wide = text.is_some();
    let lines = Arc::new(parse(text.as_deref().unwrap_or(&data)));
    if big {
        LAST.with(|l| *l = Some(Last { path: path.to_vec(), status: now, lines: lines.clone(), wide }));
    }
    (lines, wide)
}

fn write_file(path: &[u8], data: &[u8]) -> bool {
    let p = z(path);
    // GENERIC_WRITE, CREATE_ALWAYS.
    let h = unsafe { crate::file::CreateFileA(p.as_ptr(), 0x4000_0000, 0, core::ptr::null(), 2, 0, 0) };
    if h == crate::handles::INVALID_HANDLE_VALUE as usize {
        return false;
    }
    let mut done = 0u32;
    let ok = unsafe { crate::file::WriteFile(h as u32, data.as_ptr(), data.len() as u32, &mut done, 0) } != 0;
    crate::handles::CloseHandle(h as u32);
    ok
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(a, |i| i + 1);
    &s[a..b.max(a)]
}

/// A line: a section header, a key and value, or anything else.
enum Line {
    Section(Vec<u8>),
    Entry(Vec<u8>, Vec<u8>),
    Other(Vec<u8>),
}

fn parse(data: &[u8]) -> Vec<Line> {
    data.split(|&c| c == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .map(|l| {
            let t = trim(l);
            if t.first() == Some(&b'[') {
                let end = t.iter().position(|&c| c == b']').unwrap_or(t.len());
                Line::Section(trim(&t[1..end]).to_vec())
            } else if !t.is_empty() && t[0] != b';' && t.contains(&b'=') {
                let i = t.iter().position(|&c| c == b'=').unwrap();
                Line::Entry(trim(&t[..i]).to_vec(), trim(&t[i + 1..]).to_vec())
            } else {
                Line::Other(l.to_vec())
            }
        })
        .collect()
}

fn unparse(lines: &[Line]) -> Vec<u8> {
    let mut out = Vec::new();
    for l in lines {
        match l {
            Line::Section(s) => {
                out.push(b'[');
                out.extend_from_slice(s);
                out.push(b']');
            }
            Line::Entry(k, v) => {
                out.extend_from_slice(k);
                out.push(b'=');
                out.extend_from_slice(v);
            }
            Line::Other(o) => out.extend_from_slice(o),
        }
        out.extend_from_slice(b"\r\n");
    }
    // The split left an empty last line for a file ending in a newline.
    while out.ends_with(b"\r\n\r\n") {
        out.truncate(out.len() - 2);
    }
    out
}

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The entries of a section (None: no such section). A line without "="
/// (not a comment) is a key without a value: Windows lists it among the
/// keys and in the section, and gives the default for it (Outlook's
/// outlbar.inf lists shortcuts so).
fn section(lines: &[Line], app: &[u8]) -> Option<Vec<(Vec<u8>, Option<Vec<u8>>)>> {
    let mut found = None;
    let mut cur = false;
    for l in lines {
        match l {
            Line::Section(s) => {
                cur = eq(s, app);
                if cur && found.is_none() {
                    found = Some(Vec::new());
                }
            }
            Line::Entry(k, v) if cur => found.as_mut().unwrap().push((k.clone(), Some(v.clone()))),
            Line::Other(o) if cur => {
                let t = trim(o);
                if !t.is_empty() && t[0] != b';' {
                    found.as_mut().unwrap().push((t.to_vec(), None));
                }
            }
            _ => {}
        }
    }
    found
}

/// Put a NUL-separated list (ending with two NULs) into buf, as Windows
/// truncates one: the number of chars without the last NUL.
unsafe fn put_list(items: &[Vec<u8>], buf: *mut u8, size: u32) -> u32 {
    if buf.is_null() || size == 0 {
        return 0;
    }
    if size < 2 {
        unsafe { *buf = 0 };
        return 0;
    }
    let mut out = Vec::new();
    for it in items {
        out.extend_from_slice(it);
        out.push(0);
    }
    let room = size as usize - 2;
    let truncated = out.len() > room + 1;
    if out.len() > room + 1 {
        out.truncate(room);
        out.push(0);
    }
    out.push(0);
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len()) };
    if truncated { size - 2 } else { out.len() as u32 - 1 }
}

fn unquote(v: &[u8]) -> &[u8] {
    if v.len() >= 2 && ((v[0] == b'"' && v[v.len() - 1] == b'"') || (v[0] == b'\'' && v[v.len() - 1] == b'\'')) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileStringA(app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, size: u32, file: *const u8) -> u32 {
    let n = unsafe { profile_string(app, key, def, buf, size, file) };
    // W32FILE=1: each read, with what it gave.
    if crate::file::file_trace() {
        let s = |p: *const u8| if p.is_null() { alloc::string::String::from("(null)") } else { unsafe { cstr(p) }.iter().map(|&c| c as char).collect() };
        let got: alloc::string::String = if buf.is_null() { alloc::string::String::new() } else {
            unsafe { core::slice::from_raw_parts(buf, (n as usize).min(80)) }.iter().map(|&c| if c == 0 { '|' } else { c as char }).collect()
        };
        crate::trace(alloc::format!("w32: GetPrivateProfileString {} [{}] {} -> {n} \"{got}\"", s(file), s(app), s(key)).as_bytes());
    }
    n
}

unsafe fn profile_string(app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, size: u32, file: *const u8) -> u32 {
    let (lines, _) = lines_of(&path_of(unsafe { cstr(file) }));
    if app.is_null() {
        let names: Vec<Vec<u8>> = lines.iter().filter_map(|l| if let Line::Section(s) = l { Some(s.clone()) } else { None }).collect();
        return unsafe { put_list(&names, buf, size) };
    }
    let sec = section(&lines, unsafe { cstr(app) });
    if key.is_null() {
        let keys: Vec<Vec<u8>> = sec.unwrap_or_default().into_iter().map(|e| e.0).collect();
        return unsafe { put_list(&keys, buf, size) };
    }
    let k = unsafe { cstr(key) };
    let v = sec.and_then(|s| s.into_iter().find_map(|e| if eq(&e.0, k) { e.1.map(|v| unquote(&v).to_vec()) } else { None }));
    let v = v.unwrap_or_else(|| trim(unsafe { cstr(def) }).to_vec());
    if buf.is_null() || size == 0 {
        return 0;
    }
    // Truncated to fit: size - 1 chars.
    let n = v.len().min(size as usize - 1);
    unsafe { put_str(&v[..n], buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileIntA(app: *const u8, key: *const u8, def: i32, file: *const u8) -> u32 {
    let mut b = [0u8; 64];
    let n = unsafe { GetPrivateProfileStringA(app, key, c"".as_ptr() as *const u8, b.as_mut_ptr(), 64, file) } as usize;
    let s = trim(&b[..n]);
    if s.is_empty() {
        return def as u32;
    }
    let (neg, digits) = match s[0] {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let mut v: u32 = 0;
    let mut any = false;
    let (hex, digits) = if digits.len() > 2 && (digits.starts_with(b"0x") || digits.starts_with(b"0X")) { (true, &digits[2..]) } else { (false, digits) };
    for &c in digits {
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u32,
            b'a'..=b'f' if hex => (c - b'a' + 10) as u32,
            b'A'..=b'F' if hex => (c - b'A' + 10) as u32,
            _ => break,
        };
        v = v.wrapping_mul(if hex { 16 } else { 10 }).wrapping_add(d);
        any = true;
    }
    if !any {
        return 0;
    }
    if neg { v.wrapping_neg() } else { v }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileSectionA(app: *const u8, buf: *mut u8, size: u32, file: *const u8) -> u32 {
    let (lines, _) = lines_of(&path_of(unsafe { cstr(file) }));
    let items: Vec<Vec<u8>> = section(&lines, unsafe { cstr(app) })
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| {
            let mut e = k;
            if let Some(v) = v {
                e.push(b'=');
                e.extend_from_slice(&v);
            }
            e
        })
        .collect();
    unsafe { put_list(&items, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileSectionNamesA(buf: *mut u8, size: u32, file: *const u8) -> u32 {
    unsafe { GetPrivateProfileStringA(core::ptr::null(), core::ptr::null(), core::ptr::null(), buf, size, file) }
}

/// Change a file: a key's value (Some), deleted (None), or the whole
/// section deleted (key None).
fn modify(file: &[u8], app: &[u8], key: Option<&[u8]>, value: Option<&[u8]>) -> bool {
    let path = path_of(file);
    let data = read_file(&path);
    let text = utf16(&data);
    let mut lines = parse(text.as_deref().unwrap_or(&data));
    let start = lines.iter().position(|l| matches!(l, Line::Section(s) if eq(s, app)));
    match (start, key) {
        (None, None) => return true,
        (Some(i), None) => {
            let end = lines[i + 1..].iter().position(|l| matches!(l, Line::Section(_))).map_or(lines.len(), |j| i + 1 + j);
            lines.drain(i..end);
        }
        (None, Some(k)) => {
            let Some(v) = value else { return true };
            if !matches!(lines.last(), None | Some(Line::Other(_))) {
                lines.push(Line::Other(Vec::new()));
            }
            if matches!(lines.last(), Some(Line::Other(o)) if o.is_empty()) && lines.len() == 1 {
                lines.clear();
            }
            lines.push(Line::Section(app.to_vec()));
            lines.push(Line::Entry(k.to_vec(), v.to_vec()));
        }
        (Some(i), Some(k)) => {
            let end = lines[i + 1..].iter().position(|l| matches!(l, Line::Section(_))).map_or(lines.len(), |j| i + 1 + j);
            let at = (i + 1..end).find(|&j| matches!(&lines[j], Line::Entry(x, _) if eq(x, k)));
            match (at, value) {
                (Some(j), Some(v)) => lines[j] = Line::Entry(k.to_vec(), v.to_vec()),
                (Some(j), None) => {
                    lines.remove(j);
                }
                (None, Some(v)) => {
                    // After the section's last entry.
                    let last = (i + 1..end).rev().find(|&j| matches!(lines[j], Line::Entry(..))).unwrap_or(i);
                    lines.insert(last + 1, Line::Entry(k.to_vec(), v.to_vec()));
                }
                (None, None) => return true,
            }
        }
    }
    let mut out = unparse(&lines);
    if text.is_some() {
        out = [0xfeff].into_iter().chain(crate::text::to_wide(&out)).flat_map(u16::to_le_bytes).collect();
    }
    write_file(&path, &out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileStringA(app: *const u8, key: *const u8, value: *const u8, file: *const u8) -> i32 {
    // All NULL: flush the cache (there is none).
    if app.is_null() {
        return TRUE;
    }
    let k = (!key.is_null()).then(|| unsafe { cstr(key) });
    let v = (!value.is_null()).then(|| unsafe { cstr(value) });
    if modify(unsafe { cstr(file) }, unsafe { cstr(app) }, k, v) { TRUE } else { crate::fail(crate::err::ACCESS_DENIED, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileSectionA(app: *const u8, data: *const u8, file: *const u8) -> i32 {
    let f = unsafe { cstr(file) };
    let a = unsafe { cstr(app) };
    if !modify(f, a, None, None) {
        return FALSE;
    }
    if data.is_null() {
        return TRUE;
    }
    let mut p = data;
    loop {
        let e = unsafe { cstr(p) };
        if e.is_empty() {
            break;
        }
        if let Some(i) = e.iter().position(|&c| c == b'=') {
            modify(f, a, Some(trim(&e[..i])), Some(trim(&e[i + 1..])));
        }
        p = unsafe { p.add(e.len() + 1) };
    }
    TRUE
}

// ---- WIN.INI ----

const WIN_INI: &core::ffi::CStr = c"WIN.INI";

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileStringA(app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, size: u32) -> u32 {
    unsafe { GetPrivateProfileStringA(app, key, def, buf, size, WIN_INI.as_ptr() as *const u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileIntA(app: *const u8, key: *const u8, def: i32) -> u32 {
    unsafe { GetPrivateProfileIntA(app, key, def, WIN_INI.as_ptr() as *const u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProfileStringA(app: *const u8, key: *const u8, value: *const u8) -> i32 {
    unsafe { WritePrivateProfileStringA(app, key, value, WIN_INI.as_ptr() as *const u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileSectionA(app: *const u8, buf: *mut u8, size: u32) -> u32 {
    unsafe { GetPrivateProfileSectionA(app, buf, size, WIN_INI.as_ptr() as *const u8) }
}

// ---- The W forms: through the A ones ----

fn a(s: *const u16) -> Option<Vec<u8>> {
    (!s.is_null()).then(|| z(&crate::text::from_wide(unsafe { crate::wstr(s) })))
}

fn ptr(v: &Option<Vec<u8>>) -> *const u8 {
    v.as_ref().map_or(core::ptr::null(), |x| x.as_ptr())
}

/// A's result (n chars, a list when `list`) into a wide buffer.
unsafe fn widen(b: &[u8], n: u32, list: bool, buf: *mut u16, size: u32) -> u32 {
    if buf.is_null() || size == 0 {
        return 0;
    }
    let take = if list { (n as usize + 2).min(b.len()) } else { n as usize };
    let mut w = crate::text::to_wide(&b[..take]);
    if !list {
        w.truncate(size as usize - 1);
        w.push(0);
    } else if w.len() > size as usize {
        w.truncate(size as usize);
        let l = w.len();
        w[l - 1] = 0;
        if l >= 2 {
            w[l - 2] = 0;
        }
    }
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len()) };
    if list { n.min(size.saturating_sub(2)) } else { w.len() as u32 - 1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileStringW(app: *const u16, key: *const u16, def: *const u16, buf: *mut u16, size: u32, file: *const u16) -> u32 {
    let (ap, k, d, f) = (a(app), a(key), a(def), a(file));
    let mut b = alloc::vec![0u8; size as usize * 2 + 2];
    let n = unsafe { GetPrivateProfileStringA(ptr(&ap), ptr(&k), ptr(&d), b.as_mut_ptr(), size.max(1), ptr(&f)) };
    unsafe { widen(&b, n, app.is_null() || key.is_null(), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileIntW(app: *const u16, key: *const u16, def: i32, file: *const u16) -> u32 {
    let (ap, k, f) = (a(app), a(key), a(file));
    unsafe { GetPrivateProfileIntA(ptr(&ap), ptr(&k), def, ptr(&f)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileSectionW(app: *const u16, buf: *mut u16, size: u32, file: *const u16) -> u32 {
    let (ap, f) = (a(app), a(file));
    let mut b = alloc::vec![0u8; size as usize * 2 + 2];
    let n = unsafe { GetPrivateProfileSectionA(ptr(&ap), b.as_mut_ptr(), size.max(1), ptr(&f)) };
    unsafe { widen(&b, n, true, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileSectionNamesW(buf: *mut u16, size: u32, file: *const u16) -> u32 {
    let f = a(file);
    let mut b = alloc::vec![0u8; size as usize * 2 + 2];
    let n = unsafe { GetPrivateProfileSectionNamesA(b.as_mut_ptr(), size.max(1), ptr(&f)) };
    unsafe { widen(&b, n, true, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileStringW(app: *const u16, key: *const u16, value: *const u16, file: *const u16) -> i32 {
    let (ap, k, v, f) = (a(app), a(key), a(value), a(file));
    unsafe { WritePrivateProfileStringA(ptr(&ap), ptr(&k), ptr(&v), ptr(&f)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileStringW(app: *const u16, key: *const u16, def: *const u16, buf: *mut u16, size: u32) -> u32 {
    let f: Vec<u16> = crate::text::to_wide(b"WIN.INI\0");
    unsafe { GetPrivateProfileStringW(app, key, def, buf, size, f.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileIntW(app: *const u16, key: *const u16, def: i32) -> u32 {
    let (ap, k) = (a(app), a(key));
    unsafe { GetProfileIntA(ptr(&ap), ptr(&k), def) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProfileStringW(app: *const u16, key: *const u16, value: *const u16) -> i32 {
    let (ap, k, v) = (a(app), a(key), a(value));
    unsafe { WriteProfileStringA(ptr(&ap), ptr(&k), ptr(&v)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileSectionW(app: *const u16, buf: *mut u16, size: u32) -> u32 {
    let f: Vec<u16> = crate::text::to_wide(b"WIN.INI\0");
    unsafe { GetPrivateProfileSectionW(app, buf, size, f.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProfileSectionA(app: *const u8, data: *const u8) -> i32 {
    unsafe { WritePrivateProfileSectionA(app, data, WIN_INI.as_ptr() as *const u8) }
}

/// A double-NUL-terminated wide list as bytes.
unsafe fn list_a(p: *const u16) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    let mut v = Vec::new();
    let mut q = p;
    loop {
        let s = unsafe { crate::wstr(q) };
        if s.is_empty() {
            break;
        }
        v.extend_from_slice(&crate::text::from_wide(s));
        v.push(0);
        q = unsafe { q.add(s.len() + 1) };
    }
    v.push(0);
    Some(v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileSectionW(app: *const u16, data: *const u16, file: *const u16) -> i32 {
    let (ap, d, f) = (a(app), unsafe { list_a(data) }, a(file));
    unsafe { WritePrivateProfileSectionA(ptr(&ap), ptr(&d), ptr(&f)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteProfileSectionW(app: *const u16, data: *const u16) -> i32 {
    let (ap, d) = (a(app), unsafe { list_a(data) });
    unsafe { WriteProfileSectionA(ptr(&ap), ptr(&d)) }
}

// ---- Structures: the bytes in hex and a checksum byte (their sum) ----

const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileStructA(app: *const u8, key: *const u8, data: *const u8, size: u32, file: *const u8) -> i32 {
    if data.is_null() {
        // No data: the key goes.
        return unsafe { WritePrivateProfileStringA(app, key, core::ptr::null(), file) };
    }
    let b = unsafe { core::slice::from_raw_parts(data, size as usize) };
    let mut s = Vec::with_capacity(b.len() * 2 + 3);
    let mut sum = 0u8;
    for &c in b {
        s.push(HEX[(c >> 4) as usize]);
        s.push(HEX[(c & 15) as usize]);
        sum = sum.wrapping_add(c);
    }
    s.push(HEX[(sum >> 4) as usize]);
    s.push(HEX[(sum & 15) as usize]);
    s.push(0);
    unsafe { WritePrivateProfileStringA(app, key, s.as_ptr(), file) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileStructA(app: *const u8, key: *const u8, data: *mut u8, size: u32, file: *const u8) -> i32 {
    let want = size as usize * 2 + 2;
    let mut s = alloc::vec![0u8; want + 8];
    let n = unsafe { GetPrivateProfileStringA(app, key, b"\0".as_ptr(), s.as_mut_ptr(), s.len() as u32, file) } as usize;
    if n != want {
        return crate::fail(crate::err::INVALID_PARAMETER, FALSE);
    }
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut bytes = Vec::with_capacity(size as usize + 1);
    for pair in s[..n].chunks(2) {
        let (Some(h), Some(l)) = (hex(pair[0]), hex(pair[1])) else { return crate::fail(crate::err::INVALID_PARAMETER, FALSE) };
        bytes.push(h << 4 | l);
    }
    let sum = bytes[..size as usize].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    if sum != bytes[size as usize] {
        return crate::fail(crate::err::INVALID_DATA, FALSE);
    }
    if !data.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), data, size as usize) };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WritePrivateProfileStructW(app: *const u16, key: *const u16, data: *const u8, size: u32, file: *const u16) -> i32 {
    let (ap, k, f) = (a(app), a(key), a(file));
    unsafe { WritePrivateProfileStructA(ptr(&ap), ptr(&k), data, size, ptr(&f)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetPrivateProfileStructW(app: *const u16, key: *const u16, data: *mut u8, size: u32, file: *const u16) -> i32 {
    let (ap, k, f) = (a(app), a(key), a(file));
    unsafe { GetPrivateProfileStructA(ptr(&ap), ptr(&k), data, size, ptr(&f)) }
}
