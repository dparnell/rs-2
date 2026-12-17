//! The Path* calls. Each is written once over [`Ch`] and exported as A
//! and W.

use alloc::vec::Vec;

use crate::{put, slice, Ch, MAX_PATH};

fn is_sep<T: Ch>(c: T) -> bool {
    c.code() == b'\\' as u32 || c.code() == b'/' as u32
}

fn is_letter(c: u32) -> bool {
    (0x41..=0x5a).contains(&c) || (0x61..=0x7a).contains(&c)
}

/// Does the path start with `X:`?
fn has_drive<T: Ch>(p: &[T]) -> bool {
    p.len() >= 2 && is_letter(p[0].code()) && p[1].code() == b':' as u32
}

fn is_unc<T: Ch>(p: &[T]) -> bool {
    p.len() >= 2 && is_sep(p[0]) && is_sep(p[1])
}

/// The length of the root: `X:\` 3, `X:` 2, `\` 1, `\\server\share\` up
/// to the share's end (and its separator); 0 for a relative path.
pub fn root_len<T: Ch>(p: &[T]) -> usize {
    if is_unc(p) {
        let mut i = 2;
        let mut parts = 0;
        while i < p.len() {
            if is_sep(p[i]) {
                parts += 1;
                if parts == 2 {
                    return i + 1;
                }
            }
            i += 1;
        }
        return p.len();
    }
    if has_drive(p) {
        return if p.len() > 2 && is_sep(p[2]) { 3 } else { 2 };
    }
    if !p.is_empty() && is_sep(p[0]) {
        return 1;
    }
    0
}

/// Where the last component starts.
fn name_start<T: Ch>(p: &[T]) -> usize {
    let r = root_len(p);
    let mut i = p.len();
    while i > r {
        if is_sep(p[i - 1]) {
            return i;
        }
        i -= 1;
    }
    r
}

/// Where the extension (its dot) of the last component is, or the end.
fn ext_start<T: Ch>(p: &[T]) -> usize {
    let n = name_start(p);
    match p[n..].iter().rposition(|&c| c.code() == b'.' as u32) {
        Some(i) => {
            let at = n + i;
            // A name of spaces after the dot is no extension (Windows').
            if p[at + 1..].iter().any(|&c| c.code() == b' ' as u32) { p.len() } else { at }
        }
        None => p.len(),
    }
}

/// `.` and `..` taken out, separators as `\`.
fn canonical<T: Ch>(p: &[T]) -> Vec<T> {
    let r = root_len(p);
    let mut out: Vec<T> = p[..r].iter().map(|&c| if is_sep(c) { T::of(b'\\') } else { c }).collect();
    let mut parts: Vec<&[T]> = Vec::new();
    for part in p[r..].split(|&c| is_sep(c)) {
        let dots = |n: usize| part.len() == n && part.iter().all(|&c| c.code() == b'.' as u32);
        if dots(1) {
            continue;
        }
        if dots(2) {
            parts.pop();
            continue;
        }
        parts.push(part);
    }
    // A trailing separator stays (as Windows keeps "C:\dir\").
    let trailing = p.len() > r && is_sep(p[p.len() - 1]);
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() && i + 1 == parts.len() {
            break;
        }
        if i > 0 {
            out.push(T::of(b'\\'));
        }
        out.extend_from_slice(part);
    }
    if trailing && !parts.is_empty() && out.last().is_some_and(|&c| !is_sep(c)) {
        out.push(T::of(b'\\'));
    }
    if out.is_empty() {
        out.push(T::of(b'\\'));
    }
    out
}

/// PathCombine's result: `file` if it is absolute (with `dir`'s drive if
/// it starts at a root without one), else `dir\file`, canonical.
fn combine<T: Ch>(dir: &[T], file: &[T]) -> Vec<T> {
    let joined: Vec<T> = if file.is_empty() {
        dir.to_vec()
    } else if dir.is_empty() || has_drive(file) || is_unc(file) {
        file.to_vec()
    } else if is_sep(file[0]) {
        let mut v = dir[..root_len(dir).min(if has_drive(dir) { 2 } else { 0 })].to_vec();
        v.extend_from_slice(file);
        v
    } else {
        let mut v = dir.to_vec();
        if !is_sep(v[v.len() - 1]) {
            v.push(T::of(b'\\'));
        }
        v.extend_from_slice(file);
        v
    };
    canonical(&joined)
}

macro_rules! both {
    ($a:ident, $w:ident, fn($($arg:ident: $ty:ident),*) -> $ret:ident = $f:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $a($($arg: both!(@ty u8, $ty)),*) -> both!(@ret u8, $ret) {
            unsafe { $f::<u8>($($arg),*) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $w($($arg: both!(@ty u16, $ty)),*) -> both!(@ret u16, $ret) {
            unsafe { $f::<u16>($($arg),*) }
        }
    };
    (@ty $t:ty, In) => { *const $t };
    (@ty $t:ty, Out) => { *mut $t };
    (@ty $t:ty, U32) => { u32 };
    (@ret $t:ty, Ptr) => { *mut $t };
    (@ret $t:ty, i32) => { i32 };
    (@ret $t:ty, u32) => { u32 };
}

unsafe fn append<T: Ch>(path: *mut T, more: *const T) -> i32 {
    if path.is_null() {
        return 0;
    }
    let (p, m) = unsafe { (slice(path), slice(more)) };
    // A root-relative or drive-less `more` is appended, not put in place
    // of the path (PathAppend, unlike PathCombine, skips its `\`).
    let m = if !has_drive(m) && !is_unc(m) { &m[m.iter().take_while(|&&c| is_sep(c)).count()..] } else { m };
    let r = combine(p, m);
    unsafe { put(&r, path, MAX_PATH) as i32 }
}
both!(PathAppendA, PathAppendW, fn(path: Out, more: In) -> i32 = append);

unsafe fn combine_into<T: Ch>(out: *mut T, dir: *const T, file: *const T) -> *mut T {
    if out.is_null() || (dir.is_null() && file.is_null()) {
        return core::ptr::null_mut();
    }
    let r = unsafe { combine(slice(dir), slice(file)) };
    if unsafe { put(&r, out, MAX_PATH) } {
        out
    } else {
        unsafe { *out = T::NUL };
        core::ptr::null_mut()
    }
}
both!(PathCombineA, PathCombineW, fn(out: Out, dir: In, file: In) -> Ptr = combine_into);

unsafe fn canonicalize<T: Ch>(out: *mut T, src: *const T) -> i32 {
    if out.is_null() || src.is_null() {
        return 0;
    }
    let r = canonical(unsafe { slice(src) });
    unsafe { put(&r, out, MAX_PATH) as i32 }
}
both!(PathCanonicalizeA, PathCanonicalizeW, fn(out: Out, src: In) -> i32 = canonicalize);

unsafe fn attributes<T: Ch>(p: *const T) -> u32 {
    if p.is_null() {
        return u32::MAX;
    }
    if core::mem::size_of::<T>() == 1 {
        unsafe { crate::GetFileAttributesA(p as *const u8) }
    } else {
        unsafe { crate::GetFileAttributesW(p as *const u16) }
    }
}

unsafe fn file_exists<T: Ch>(p: *const T) -> i32 {
    (unsafe { attributes(p) } != u32::MAX) as i32
}
both!(PathFileExistsA, PathFileExistsW, fn(p: In) -> i32 = file_exists);

/// FILE_ATTRIBUTE_DIRECTORY (0x10) for a directory, else 0.
unsafe fn is_directory<T: Ch>(p: *const T) -> i32 {
    let a = unsafe { attributes(p) };
    if a != u32::MAX && a & 0x10 != 0 { 0x10 } else { 0 }
}
both!(PathIsDirectoryA, PathIsDirectoryW, fn(p: In) -> i32 = is_directory);

unsafe fn remove_file_spec<T: Ch>(p: *mut T) -> i32 {
    if p.is_null() {
        return 0;
    }
    let s = unsafe { slice(p) };
    let r = root_len(s);
    let n = name_start(s);
    // "C:\dir\name" -> "C:\dir", "C:\name" -> "C:\", "name" -> "".
    let mut end = n;
    while end > r && is_sep(s[end - 1]) {
        end -= 1;
    }
    let end = if end < r { r } else { end };
    if end == s.len() {
        return 0;
    }
    unsafe { *p.add(end) = T::NUL };
    1
}
both!(PathRemoveFileSpecA, PathRemoveFileSpecW, fn(p: Out) -> i32 = remove_file_spec);

unsafe fn add_backslash<T: Ch>(p: *mut T) -> *mut T {
    if p.is_null() {
        return p;
    }
    let n = unsafe { crate::len(p) };
    if n > 0 && !is_sep(unsafe { *p.add(n - 1) }) {
        if n + 2 > MAX_PATH {
            return core::ptr::null_mut();
        }
        unsafe {
            *p.add(n) = T::of(b'\\');
            *p.add(n + 1) = T::NUL;
            return p.add(n + 1);
        }
    }
    unsafe { p.add(n) }
}
both!(PathAddBackslashA, PathAddBackslashW, fn(p: Out) -> Ptr = add_backslash);

unsafe fn remove_backslash<T: Ch>(p: *mut T) -> *mut T {
    if p.is_null() {
        return p;
    }
    let s = unsafe { slice(p) };
    let n = s.len();
    if n == 0 {
        return p;
    }
    if is_sep(s[n - 1]) && n > root_len(s) {
        unsafe { *p.add(n - 1) = T::NUL };
        return unsafe { p.add(n - 1) };
    }
    unsafe { p.add(n - 1) }
}
both!(PathRemoveBackslashA, PathRemoveBackslashW, fn(p: Out) -> Ptr = remove_backslash);

unsafe fn find_file_name<T: Ch>(p: *const T) -> *mut T {
    if p.is_null() {
        return p as *mut T;
    }
    let s = unsafe { slice(p) };
    // A trailing separator: the name before it (Windows').
    let t = if s.len() > 1 && is_sep(s[s.len() - 1]) { &s[..s.len() - 1] } else { s };
    let n = t.iter().rposition(|&c| is_sep(c) || c.code() == b':' as u32).map_or(0, |i| i + 1);
    unsafe { p.add(n) as *mut T }
}
both!(PathFindFileNameA, PathFindFileNameW, fn(p: In) -> Ptr = find_file_name);

unsafe fn find_extension<T: Ch>(p: *const T) -> *mut T {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let s = unsafe { slice(p) };
    unsafe { p.add(ext_start(s)) as *mut T }
}
both!(PathFindExtensionA, PathFindExtensionW, fn(p: In) -> Ptr = find_extension);

unsafe fn remove_extension<T: Ch>(p: *mut T) -> u32 {
    if !p.is_null() {
        let s = unsafe { slice(p) };
        let e = ext_start(s);
        unsafe { *p.add(e) = T::NUL };
    }
    0
}
both!(PathRemoveExtensionA, PathRemoveExtensionW, fn(p: Out) -> u32 = remove_extension);

unsafe fn rename_extension<T: Ch>(p: *mut T, ext: *const T) -> i32 {
    if p.is_null() || ext.is_null() {
        return 0;
    }
    let s = unsafe { slice(p) };
    let mut v = s[..ext_start(s)].to_vec();
    v.extend_from_slice(unsafe { slice(ext) });
    unsafe { put(&v, p, MAX_PATH) as i32 }
}
both!(PathRenameExtensionA, PathRenameExtensionW, fn(p: Out, ext: In) -> i32 = rename_extension);

unsafe fn add_extension<T: Ch>(p: *mut T, ext: *const T) -> i32 {
    if p.is_null() {
        return 0;
    }
    let s = unsafe { slice(p) };
    if ext_start(s) != s.len() {
        return 0;
    }
    let mut v = s.to_vec();
    let e = unsafe { slice(ext) };
    if e.is_empty() {
        v.extend([b'.', b'e', b'x', b'e'].map(T::of));
    } else {
        v.extend_from_slice(e);
    }
    unsafe { put(&v, p, MAX_PATH) as i32 }
}
both!(PathAddExtensionA, PathAddExtensionW, fn(p: Out, ext: In) -> i32 = add_extension);

unsafe fn strip_path<T: Ch>(p: *mut T) -> u32 {
    if !p.is_null() {
        let name = unsafe { find_file_name(p) };
        let v = unsafe { slice(name) }.to_vec();
        unsafe { put(&v, p, v.len() + 1) };
    }
    0
}
both!(PathStripPathA, PathStripPathW, fn(p: Out) -> u32 = strip_path);

unsafe fn strip_to_root<T: Ch>(p: *mut T) -> i32 {
    if p.is_null() {
        return 0;
    }
    let s = unsafe { slice(p) };
    let r = root_len(s);
    unsafe { *p.add(r) = T::NUL };
    (r > 0) as i32
}
both!(PathStripToRootA, PathStripToRootW, fn(p: Out) -> i32 = strip_to_root);

unsafe fn skip_root<T: Ch>(p: *const T) -> *mut T {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let s = unsafe { slice(p) };
    let r = root_len(s);
    if r == 0 || (r == 2 && has_drive(s)) {
        return core::ptr::null_mut();
    }
    unsafe { p.add(r) as *mut T }
}
both!(PathSkipRootA, PathSkipRootW, fn(p: In) -> Ptr = skip_root);

unsafe fn is_relative<T: Ch>(p: *const T) -> i32 {
    let s = unsafe { slice(p) };
    (root_len(s) == 0) as i32
}
both!(PathIsRelativeA, PathIsRelativeW, fn(p: In) -> i32 = is_relative);

unsafe fn is_root<T: Ch>(p: *const T) -> i32 {
    let s = unsafe { slice(p) };
    let r = root_len(s);
    (r > 0 && r == s.len()) as i32
}
both!(PathIsRootA, PathIsRootW, fn(p: In) -> i32 = is_root);

unsafe fn is_unc_path<T: Ch>(p: *const T) -> i32 {
    is_unc(unsafe { slice(p) }) as i32
}
both!(PathIsUNCA, PathIsUNCW, fn(p: In) -> i32 = is_unc_path);

unsafe fn is_file_spec<T: Ch>(p: *const T) -> i32 {
    let s = unsafe { slice(p) };
    (!s.iter().any(|&c| is_sep(c) || c.code() == b':' as u32)) as i32
}
both!(PathIsFileSpecA, PathIsFileSpecW, fn(p: In) -> i32 = is_file_spec);

unsafe fn find_next_component<T: Ch>(p: *const T) -> *mut T {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let s = unsafe { slice(p) };
    if s.is_empty() {
        return core::ptr::null_mut();
    }
    match s.iter().position(|&c| is_sep(c)) {
        Some(i) => unsafe { p.add(i + 1) as *mut T },
        None => unsafe { p.add(s.len()) as *mut T },
    }
}
both!(PathFindNextComponentA, PathFindNextComponentW, fn(p: In) -> Ptr = find_next_component);

unsafe fn quote_spaces<T: Ch>(p: *mut T) -> i32 {
    if p.is_null() {
        return 0;
    }
    let s = unsafe { slice(p) };
    if !s.iter().any(|&c| c.code() == b' ' as u32) {
        return 0;
    }
    let mut v = alloc::vec![T::of(b'"')];
    v.extend_from_slice(s);
    v.push(T::of(b'"'));
    unsafe { put(&v, p, MAX_PATH) as i32 }
}
both!(PathQuoteSpacesA, PathQuoteSpacesW, fn(p: Out) -> i32 = quote_spaces);

unsafe fn unquote_spaces<T: Ch>(p: *mut T) -> u32 {
    if !p.is_null() {
        let s = unsafe { slice(p) };
        let q = T::of(b'"');
        if s.len() >= 2 && s[0] == q && s[s.len() - 1] == q {
            let v = s[1..s.len() - 1].to_vec();
            unsafe { put(&v, p, v.len() + 1) };
        }
    }
    0
}
both!(PathUnquoteSpacesA, PathUnquoteSpacesW, fn(p: Out) -> u32 = unquote_spaces);

/// Where a command line's arguments start (after the program, which may
/// be quoted, and the spaces after it).
fn args_start<T: Ch>(s: &[T]) -> usize {
    let mut quoted = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i].code();
        if c == b'"' as u32 {
            quoted = !quoted;
        } else if c == b' ' as u32 && !quoted {
            break;
        }
        i += 1;
    }
    while i < s.len() && s[i].code() == b' ' as u32 {
        i += 1;
    }
    i
}

unsafe fn get_args<T: Ch>(p: *const T) -> *mut T {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let s = unsafe { slice(p) };
    unsafe { p.add(args_start(s)) as *mut T }
}
both!(PathGetArgsA, PathGetArgsW, fn(p: In) -> Ptr = get_args);

unsafe fn remove_args<T: Ch>(p: *mut T) -> u32 {
    if !p.is_null() {
        let s = unsafe { slice(p) };
        let mut end = args_start(s);
        while end > 0 && s[end - 1].code() == b' ' as u32 {
            end -= 1;
        }
        unsafe { *p.add(end) = T::NUL };
    }
    0
}
both!(PathRemoveArgsA, PathRemoveArgsW, fn(p: Out) -> u32 = remove_args);

unsafe fn remove_blanks<T: Ch>(p: *mut T) -> u32 {
    if !p.is_null() {
        let s = unsafe { slice(p) };
        let sp = |c: &T| c.code() == b' ' as u32;
        let a = s.iter().position(|c| !sp(c)).unwrap_or(s.len());
        let b = s.iter().rposition(|c| !sp(c)).map_or(a, |i| i + 1);
        let v = s[a..b].to_vec();
        unsafe { put(&v, p, v.len() + 1) };
    }
    0
}
both!(PathRemoveBlanksA, PathRemoveBlanksW, fn(p: Out) -> u32 = remove_blanks);

/// Does `name` match the wildcard pattern `pat` (`*`, `?`; no case)?
fn matches<T: Ch>(name: &[T], pat: &[T]) -> bool {
    let (mut n, mut p) = (0, 0);
    let (mut star, mut back) = (usize::MAX, 0);
    while n < name.len() {
        if p < pat.len() && (pat[p].code() == b'?' as u32 || pat[p].upper() == name[n].upper()) {
            n += 1;
            p += 1;
        } else if p < pat.len() && pat[p].code() == b'*' as u32 {
            star = p;
            p += 1;
            back = n;
        } else if star != usize::MAX {
            p = star + 1;
            back += 1;
            n = back;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p].code() == b'*' as u32 {
        p += 1;
    }
    // "*.*" matches a name without a dot too.
    p == pat.len() || (pat[p..].len() == 2 && pat[p].code() == b'.' as u32 && pat[p + 1].code() == b'*' as u32)
}

unsafe fn match_spec<T: Ch>(p: *const T, spec: *const T) -> i32 {
    let (s, specs) = unsafe { (slice(p), slice(spec)) };
    let name = &s[name_start(s)..];
    // Several patterns separated by ';' (and the spaces after).
    for pat in specs.split(|&c| c.code() == b';' as u32) {
        let pat = &pat[pat.iter().take_while(|&&c| c.code() == b' ' as u32).count()..];
        if !pat.is_empty() && matches(name, pat) {
            return 1;
        }
    }
    0
}
both!(PathMatchSpecA, PathMatchSpecW, fn(p: In, spec: In) -> i32 = match_spec);

/// PathGetDriveNumber: 0 for A: and on, -1 for none.
unsafe fn drive_number<T: Ch>(p: *const T) -> i32 {
    let s = unsafe { slice(p) };
    if has_drive(s) { (s[0].upper() - b'A' as u32) as i32 } else { -1 }
}
both!(PathGetDriveNumberA, PathGetDriveNumberW, fn(p: In) -> i32 = drive_number);

unsafe fn build_root<T: Ch>(out: *mut T, drive: u32) -> *mut T {
    if out.is_null() || drive > 25 {
        return out;
    }
    unsafe { put(&[T::of(b'A' + drive as u8), T::of(b':'), T::of(b'\\')], out, 4) };
    out
}
both!(PathBuildRootA, PathBuildRootW, fn(out: Out, drive: U32) -> Ptr = build_root);

unsafe fn common_prefix<T: Ch>(a: *const T, b: *const T, out: *mut T) -> i32 {
    let (x, y) = unsafe { (slice(a), slice(b)) };
    // The longest run of whole components the two share (the root, if
    // that is all, with its separator).
    let same = |i: usize| x[i].upper() == y[i].upper() || (is_sep(x[i]) && is_sep(y[i]));
    let mut end = 0;
    let mut i = 0;
    while i < x.len() && i < y.len() && same(i) {
        i += 1;
        let x_end = i == x.len() || is_sep(x[i]);
        let y_end = i == y.len() || is_sep(y[i]);
        if (x_end && y_end) || is_sep(x[i - 1]) {
            end = i;
        }
    }
    let r = root_len(x);
    while end > r && is_sep(x[end - 1]) {
        end -= 1;
    }
    if end < r && end > 0 {
        end = 0;
    }
    if !out.is_null() {
        unsafe { put(&x[..end], out, MAX_PATH) };
    }
    end as i32
}
both!(PathCommonPrefixA, PathCommonPrefixW, fn(a: In, b: In, out: Out) -> i32 = common_prefix);

/// PathRelativePathTo: `to` as seen from the directory `from` (or the
/// one its file is in): "..\\" for each level up, then the rest.
unsafe fn relative_to<T: Ch>(out: *mut T, from: *const T, from_attr: u32, to: *const T, _to_attr: u32) -> i32 {
    if out.is_null() || from.is_null() || to.is_null() {
        return 0;
    }
    let (from, to) = unsafe { (slice(from), slice(to)) };
    const DIRECTORY: u32 = 0x10;
    // (The separator before a file's name goes with it.)
    let mut end = if from_attr & DIRECTORY != 0 { from.len() } else { name_start(from) };
    while end > 0 && is_sep(from[end - 1]) {
        end -= 1;
    }
    let dir: Vec<&[T]> = from[..end].split(|&c| is_sep(c)).collect();
    let there: Vec<&[T]> = to.split(|&c| is_sep(c)).collect();
    let low = |c: T| if (0x41..=0x5a).contains(&c.code()) { c.code() + 32 } else { c.code() };
    let same = dir.iter().zip(&there).take_while(|(a, b)| a.len() == b.len() && a.iter().zip(b.iter()).all(|(&x, &y)| low(x) == low(y))).count();
    if same == 0 {
        unsafe { *out = T::of(0) };
        return 0;
    }
    let mut v: Vec<T> = Vec::new();
    let up = dir.len() - same;
    if up == 0 {
        v.extend([T::of(b'.')]);
    }
    for i in 0..up {
        if i > 0 {
            v.push(T::of(b'\\'));
        }
        v.extend([T::of(b'.'), T::of(b'.')]);
    }
    for p in &there[same..] {
        v.push(T::of(b'\\'));
        v.extend_from_slice(p);
    }
    if v.len() >= MAX_PATH {
        unsafe { *out = T::of(0) };
        return 0;
    }
    unsafe { put(&v, out, MAX_PATH) };
    1
}
both!(PathRelativePathToA, PathRelativePathToW, fn(out: Out, from: In, fa: U32, to: In, ta: U32) -> i32 = relative_to);

/// PathIsURL: a scheme (two or more letters, digits, `+`, `-` or `.`,
/// starting with a letter) and a colon.
unsafe fn is_url<T: Ch>(p: *const T) -> i32 {
    let s = unsafe { slice(p) };
    let Some(colon) = s.iter().position(|&c| c.code() == b':' as u32) else { return 0 };
    let scheme = &s[..colon];
    let ok = scheme.len() >= 2
        && is_letter(scheme[0].code())
        && scheme.iter().all(|&c| {
            let c = c.code();
            is_letter(c) || (0x30..=0x39).contains(&c) || c == b'+' as u32 || c == b'-' as u32 || c == b'.' as u32
        });
    ok as i32
}
both!(PathIsURLA, PathIsURLW, fn(p: In) -> i32 = is_url);
