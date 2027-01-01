//! ShellExecute(Ex) and FindExecutable (programs; Control Panel applets
//! through CONTROL.EXE; documents by the registry's associations, plain
//! text without one in OS/2's System Editor; anything else is
//! SE_ERR_NOASSOC), SHFileOperation (copy, move,
//! delete and rename, folders too, wildcards; no confirmations and no
//! recycle bin), CommandLineToArgvW, and the calls that have nothing to
//! do here: drag and drop from other programs (none comes), the
//! notification area, change notifications.

use alloc::vec::Vec;

use crate::pidl::*;
use crate::*;

const SE_ERR_FNF: u32 = 2;
const SE_ERR_NOASSOC: u32 = 31;
const SEE_MASK_IDLIST: u32 = 0x4;
const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalAlloc"]
    fn LocalAlloc(flags: u32, n: usize) -> *mut u8;
}

fn is_program(path: &[u8]) -> bool {
    let l: Vec<u8> = path.iter().map(|c| c.to_ascii_lowercase()).collect();
    l.ends_with(b".exe") || l.ends_with(b".com") || l.ends_with(b".bat") || l.ends_with(b".cmd")
}

// (OS/2's convention: the caller cleans up.)
unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExW"]
    fn RegOpenKeyExW(key: u32, sub: *const u16, opt: u32, sam: u32, out: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegQueryValueExW"]
    fn RegQueryValueExW(key: u32, name: *const u16, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.ExpandEnvironmentStringsA"]
    fn ExpandEnvironmentStringsA(src: *const u8, dst: *mut u8, n: u32) -> u32;
}

/// The default value (a string) of a key under HKEY_CLASSES_ROOT.
fn class_value(path: &[u8]) -> Option<Vec<u8>> {
    let k: Vec<u16> = path.iter().map(|&c| c as u16).chain([0]).collect();
    let mut key = 0;
    if unsafe { RegOpenKeyExW(0x8000_0000, k.as_ptr(), 0, 0x2_0019, &mut key) } != 0 {
        return None;
    }
    let (mut buf, mut ty) = ([0u16; 600], 0);
    let mut n = 1198u32;
    let r = unsafe { RegQueryValueExW(key, [0u16].as_ptr(), 0, &mut ty, buf.as_mut_ptr() as *mut u8, &mut n) };
    unsafe { RegCloseKey(key) };
    if r != 0 || !matches!(ty, 1 | 2) {
        return None;
    }
    let mut v = narrow(&wstr(buf.as_ptr()));
    if ty == 2 {
        let mut out = [0u8; 600];
        let m = unsafe { ExpandEnvironmentStringsA(z(&v).as_ptr(), out.as_mut_ptr(), 600) };
        if m == 0 || m > 600 {
            return None;
        }
        v = unsafe { cstr(out.as_ptr()) }.to_vec();
    }
    (!v.is_empty()).then_some(v)
}

/// The command that opens a document (`verb`: "open" when empty): its
/// extension's class's shell\<verb>\command, with the file for %1 (or at
/// its end: what a DDE conversation would tell the program). Plain text
/// without one opens in OS/2's System Editor.
fn association(file: &[u8], verb: &[u8]) -> Option<Vec<u8>> {
    let name = base(file);
    let ext = &name[name.iter().rposition(|&c| c == b'.')?..];
    let verb = if verb.is_empty() { b"open" } else { verb };
    let command = |class: &[u8]| class_value(&[class, b"\\shell\\", verb, b"\\command"].concat());
    let found = class_value(ext).and_then(|c| command(&c)).or_else(|| command(ext));
    let Some(c) = found else {
        let text = [&b".txt"[..], b".log", b".ini", b".inf"].contains(&&ext.to_ascii_lowercase()[..]);
        return (text && verb.eq_ignore_ascii_case(b"open")).then(|| [b"E.EXE \"", file, b"\""].concat());
    };
    let (mut out, mut given, mut i) = (Vec::new(), false, 0);
    while i < c.len() {
        if c[i] == b'%' && i + 1 < c.len() {
            match c[i + 1] {
                b'1' | b'l' | b'L' => {
                    out.extend_from_slice(file);
                    given = true;
                }
                b'%' => out.push(b'%'),
                // (%2 and up, %*: there are no more.)
                _ => {}
            }
            i += 2;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    if !given {
        out.extend_from_slice(b" \"");
        out.extend_from_slice(file);
        out.push(b'"');
    }
    Some(out)
}

/// The program of a command line.
fn program_of(cmd: &[u8]) -> Vec<u8> {
    match cmd.strip_prefix(b"\"") {
        Some(q) => q.split(|&c| c == b'"').next().unwrap_or(q).to_vec(),
        None => {
            // Without quotes, a path with blanks ends at its .EXE.
            let l = cmd.to_ascii_lowercase();
            let n = l.windows(4).position(|w| w == b".exe").map(|i| i + 4);
            cmd[..n.unwrap_or_else(|| cmd.iter().position(|&c| c == b' ').unwrap_or(cmd.len()))].to_vec()
        }
    }
}

/// Run a program, or a document's: its process (and thread) handles, or
/// an SE_ERR_*.
fn run(verb: &[u8], file: &[u8], params: &[u8], dir: &[u8], show: u32) -> Result<(u32, u32), u32> {
    let mut file = file.to_vec();
    if !exists(&file) && !is_program(&file) {
        let mut e = file.clone();
        e.extend_from_slice(b".exe");
        if exists(&e) {
            file = e;
        }
    }
    if !exists(&file) && file.iter().any(|&c| c == b'\\' || c == b':') {
        return Err(SE_ERR_FNF);
    }
    // A Control Panel applet opens in CONTROL.EXE, as Windows' "cplfile"
    // association has it.
    if file.to_ascii_lowercase().ends_with(b".cpl") {
        let mut p = Vec::new();
        p.push(b'"');
        p.extend_from_slice(&file);
        p.push(b'"');
        if !params.is_empty() {
            p.push(b',');
            p.extend_from_slice(params);
        }
        return run(b"", b"CONTROL.EXE", &p, dir, show);
    }
    let mut cmd = Vec::new();
    if is_program(&file) {
        cmd.push(b'"');
        cmd.extend_from_slice(&file);
        cmd.push(b'"');
    } else if !exists(&file) {
        return Err(SE_ERR_NOASSOC);
    } else {
        cmd = association(&file, verb).ok_or(SE_ERR_NOASSOC)?;
    }
    if !params.is_empty() {
        cmd.push(b' ');
        cmd.extend_from_slice(params);
    }
    cmd.push(0);
    // STARTUPINFOA: cb, ..., dwFlags (STARTF_USESHOWWINDOW), wShowWindow.
    const SIZE: usize = at(68, 104);
    const FLAGS: usize = at(44, 60);
    let mut si = [0u8; SIZE];
    si[0..4].copy_from_slice(&(SIZE as u32).to_le_bytes());
    si[FLAGS..FLAGS + 4].copy_from_slice(&1u32.to_le_bytes());
    si[FLAGS + 4..FLAGS + 6].copy_from_slice(&(show as u16).to_le_bytes());
    let mut pi = [0usize; at(4, 3)];
    let d = z(dir);
    let ok = unsafe { CreateProcessA(core::ptr::null(), cmd.as_mut_ptr(), 0, 0, 0, 0, 0, if dir.is_empty() { core::ptr::null() } else { d.as_ptr() }, si.as_ptr(), pi.as_mut_ptr() as *mut u32) };
    if ok == 0 {
        let e = unsafe { GetLastError() };
        return Err(if e < 32 && e != 0 { e } else { SE_ERR_FNF });
    }
    Ok((pi[0] as u32, pi[1] as u32))
}

fn execute(verb: &[u8], file: &[u8], params: &[u8], dir: &[u8], show: u32) -> Result<u32, u32> {
    let (p, t) = run(verb, file, params, dir, show)?;
    unsafe { CloseHandle(t) };
    Ok(p)
}

/// ShellExecuteA(hwnd, verb, file, parameters, directory, show): above
/// 32 when it ran.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellExecuteA(_h: u32, verb: *const u8, file: *const u8, params: *const u8, dir: *const u8, show: u32) -> usize {
    match execute(unsafe { cstr(verb) }, unsafe { cstr(file) }, unsafe { cstr(params) }, unsafe { cstr(dir) }, show) {
        Ok(p) => {
            unsafe { CloseHandle(p) };
            42
        }
        Err(e) => e as usize,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellExecuteW(_h: u32, verb: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: u32) -> usize {
    match execute(&narrow(&wstr(verb)), &narrow(&wstr(file)), &narrow(&wstr(params)), &narrow(&wstr(dir)), show) {
        Ok(p) => {
            unsafe { CloseHandle(p) };
            42
        }
        Err(e) => e as usize,
    }
}

/// SHELLEXECUTEINFO: cbSize, fMask, hwnd, lpVerb, lpFile,
/// lpParameters, lpDirectory, nShow, hInstApp (out), lpIDList, ...,
/// hProcess (out, at 56). Win64: the handles and pointers from 8 on.
unsafe fn execute_ex(p: usize, wide: bool) -> i32 {
    if p == 0 {
        unsafe { SetLastError(87) };
        return 0;
    }
    let s = |off: usize| -> Vec<u8> {
        let q = rdw(p, off);
        if wide { narrow(&wstr(q as *const u16)) } else { unsafe { cstr(q as *const u8) }.to_vec() }
    };
    let mask = rd32(p, 4);
    let mut file = s(at(16, 24));
    if file.is_empty() && mask & SEE_MASK_IDLIST != 0 {
        file = items_path(&unsafe { decode(rdw(p, at(36, 64)) as *const u8) }).unwrap_or_default();
    }
    match execute(&s(at(12, 16)), &file, &s(at(20, 32)), &s(at(24, 40)), rd32(p, at(28, 48))) {
        Ok(h) => {
            wrw(p, at(32, 56), 42);
            if mask & SEE_MASK_NOCLOSEPROCESS != 0 {
                wrw(p, at(56, 104), handle(h));
            } else {
                unsafe { CloseHandle(h) };
                wrw(p, at(56, 104), 0);
            }
            1
        }
        Err(e) => {
            wrw(p, at(32, 56), e as usize);
            unsafe { SetLastError(if e == SE_ERR_NOASSOC { 1155 } else { e }) }; // ERROR_NO_ASSOCIATION
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellExecuteExA(p: usize) -> i32 {
    unsafe { execute_ex(p, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellExecuteExW(p: usize) -> i32 {
    unsafe { execute_ex(p, true) }
}

/// FindExecutable: a program is its own, a document's is its
/// association's.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindExecutableA(file: *const u8, _dir: *const u8, out: *mut u8) -> usize {
    let f = unsafe { cstr(file) };
    if is_program(f) && exists(f) {
        put_a(f, out, 260);
        return 42;
    }
    if exists(f) && let Some(c) = association(f, b"") {
        put_a(&program_of(&c), out, 260);
        return 42;
    }
    put_a(b"", out, 1);
    if exists(f) { SE_ERR_NOASSOC as usize } else { SE_ERR_FNF as usize }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindExecutableW(file: *const u16, _dir: *const u16, out: *mut u16) -> usize {
    let f = narrow(&wstr(file));
    if is_program(&f) && exists(&f) {
        put_w(&f, out, 260);
        return 42;
    }
    if exists(&f) && let Some(c) = association(&f, b"") {
        put_w(&program_of(&c), out, 260);
        return 42;
    }
    put_w(b"", out, 1);
    if exists(&f) { SE_ERR_NOASSOC as usize } else { SE_ERR_FNF as usize }
}

// ---- SHFileOperation ----

/// A double-NUL-terminated list of paths.
fn path_list(p: usize, wide: bool) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    if p == 0 {
        return v;
    }
    let mut at = p;
    loop {
        let s = if wide { narrow(&wstr(at as *const u16)) } else { unsafe { cstr(at as *const u8) }.to_vec() };
        if s.is_empty() {
            return v;
        }
        at += (s.len() + 1) * if wide { 2 } else { 1 };
        v.push(s);
        if v.len() > 4096 {
            return v;
        }
    }
}

/// Wildcards expanded (the directory's matches).
fn expand(p: &[u8]) -> Vec<Vec<u8>> {
    if !p.iter().any(|&c| c == b'*' || c == b'?') {
        return alloc::vec![p.to_vec()];
    }
    let dir = match p.iter().rposition(|&c| c == b'\\') {
        Some(i) => p[..i].to_vec(),
        None => Vec::new(),
    };
    let mut v = Vec::new();
    let mut d = [0u8; 320];
    let h = unsafe { FindFirstFileA(z(p).as_ptr(), d.as_mut_ptr()) };
    if h == u32::MAX {
        return v;
    }
    loop {
        let n = find_name(&d);
        if n != b"." && n != b".." {
            v.push(if dir.is_empty() { n } else { join(&dir, &n) });
        }
        if unsafe { FindNextFileA(h, d.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    v
}

fn is_dir(p: &[u8]) -> bool {
    let a = unsafe { GetFileAttributesA(z(p).as_ptr()) };
    a != u32::MAX && a & FILE_ATTRIBUTE_DIRECTORY != 0
}

fn base(p: &[u8]) -> &[u8] {
    p.rsplit(|&c| c == b'\\').next().unwrap_or(p)
}

fn copy_tree(from: &[u8], to: &[u8]) -> bool {
    if !is_dir(from) {
        return unsafe { CopyFileA(z(from).as_ptr(), z(to).as_ptr(), 0) } != 0;
    }
    unsafe { CreateDirectoryA(z(to).as_ptr(), 0) };
    let mut ok = true;
    for f in expand(&join(from, b"*")) {
        ok &= copy_tree(&f, &join(to, base(&f)));
    }
    ok
}

fn delete_tree(p: &[u8]) -> bool {
    if !is_dir(p) {
        return unsafe { DeleteFileA(z(p).as_ptr()) } != 0;
    }
    let mut ok = true;
    for f in expand(&join(p, b"*")) {
        ok &= delete_tree(&f);
    }
    ok && unsafe { RemoveDirectoryA(z(p).as_ptr()) } != 0
}

/// SHFILEOPSTRUCT (packed, but not in Win64): hwnd, wFunc, pFrom, pTo, fFlags (WORD),
/// fAnyOperationsAborted (at 18).
unsafe fn file_op(p: usize, wide: bool) -> i32 {
    if p == 0 {
        return 87;
    }
    let func = rd32(p, W);
    let from: Vec<Vec<u8>> = path_list(rdw(p, 2 * W), wide).iter().flat_map(|f| expand(f)).collect();
    let to = path_list(rdw(p, 3 * W), wide);
    let multi = unsafe { ((p + 4 * W) as *const u16).read_unaligned() } & 0x1 != 0; // FOF_MULTIDESTFILES
    wr32(p, at(18, 36), 0);
    if from.is_empty() {
        return 2;
    }
    let mut ok = true;
    for (i, f) in from.iter().enumerate() {
        let dest = |i: usize| -> Vec<u8> {
            let t = if multi { to.get(i).cloned().unwrap_or_default() } else { to.first().cloned().unwrap_or_default() };
            // Into a folder: the same name there.
            if is_dir(&t) && !multi { join(&t, base(f)) } else { t }
        };
        ok &= match func {
            1 => {
                let d = dest(i);
                (unsafe { MoveFileA(z(f).as_ptr(), z(&d).as_ptr()) }) != 0 || (copy_tree(f, &d) && delete_tree(f))
            }
            2 => {
                // Several files to a folder not there yet: it is made.
                if from.len() > 1 && !multi && !to.is_empty() && !exists(&to[0]) {
                    make_dirs(&to[0]);
                }
                copy_tree(f, &dest(i))
            }
            3 => delete_tree(f),
            4 => {
                let d = to.get(i).cloned().unwrap_or_default();
                (unsafe { MoveFileA(z(f).as_ptr(), z(&d).as_ptr()) }) != 0
            }
            _ => return 87,
        };
    }
    if ok { 0 } else { 0x7c } // DE_INVALIDFILES
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHFileOperationA(p: usize) -> i32 {
    unsafe { file_op(p, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHFileOperationW(p: usize) -> i32 {
    unsafe { file_op(p, true) }
}

// ---- CommandLineToArgvW ----

/// CommandLineToArgvW(cmdline, argc): Windows' rules (2n backslashes and
/// a quote: n backslashes and a quote's meaning; 2n+1: n and a quote);
/// one LocalAlloc block the caller LocalFrees.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CommandLineToArgvW(cmd: *const u16, argc: *mut i32) -> usize {
    let s = wstr(cmd);
    let mut args: Vec<Vec<u16>> = Vec::new();
    let mut i = 0;
    let q = b'"' as u16;
    let bs = b'\\' as u16;
    let sp = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
    // The program name: up to the next quote, or a space.
    if !s.is_empty() {
        let mut a = Vec::new();
        if s[0] == q {
            i = 1;
            while i < s.len() && s[i] != q {
                a.push(s[i]);
                i += 1;
            }
            i += 1;
        } else {
            while i < s.len() && !sp(s[i]) {
                a.push(s[i]);
                i += 1;
            }
        }
        args.push(a);
    }
    loop {
        while i < s.len() && sp(s[i]) {
            i += 1;
        }
        if i >= s.len() {
            break;
        }
        let mut a = Vec::new();
        let mut quoted = false;
        while i < s.len() && (quoted || !sp(s[i])) {
            if s[i] == bs {
                let mut n = 0;
                while i < s.len() && s[i] == bs {
                    n += 1;
                    i += 1;
                }
                if i < s.len() && s[i] == q {
                    a.extend(core::iter::repeat_n(bs, n / 2));
                    if n % 2 == 1 {
                        a.push(q);
                        i += 1;
                    }
                } else {
                    a.extend(core::iter::repeat_n(bs, n));
                }
                continue;
            }
            if s[i] == q {
                if quoted && i + 1 < s.len() && s[i + 1] == q {
                    a.push(q);
                    i += 2;
                    continue;
                }
                quoted = !quoted;
                i += 1;
                continue;
            }
            a.push(s[i]);
            i += 1;
        }
        args.push(a);
    }
    if args.is_empty() {
        args.push(Vec::new());
    }
    let ptrs = W * (args.len() + 1);
    let size = ptrs + args.iter().map(|a| 2 * (a.len() + 1)).sum::<usize>();
    let block = unsafe { LocalAlloc(0x40, size) }; // LPTR
    if block.is_null() {
        return 0;
    }
    let base = block as usize;
    let mut at = base + ptrs;
    for (k, a) in args.iter().enumerate() {
        wrw(base, W * k, at);
        for (j, c) in a.iter().enumerate() {
            unsafe { ((at + 2 * j) as *mut u16).write_unaligned(*c) };
        }
        unsafe { ((at + 2 * a.len()) as *mut u16).write_unaligned(0) };
        at += 2 * (a.len() + 1);
    }
    wrw(base, W * args.len(), 0);
    if !argc.is_null() {
        unsafe { *argc = args.len() as i32 };
    }
    base
}

// ---- Nothing to do here ----

/// Files dropped from other programs: none come here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DragAcceptFiles(_h: u32, _accept: i32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DragQueryFileA(_drop: u32, _i: u32, buf: *mut u8, n: u32) -> u32 {
    put_a(b"", buf, n as usize);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DragQueryFileW(_drop: u32, _i: u32, buf: *mut u16, n: u32) -> u32 {
    put_w(b"", buf, n as usize);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DragQueryPoint(_drop: u32, p: *mut i32) -> i32 {
    if !p.is_null() {
        unsafe {
            *p = 0;
            *p.add(1) = 0;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DragFinish(_drop: u32) {}

/// The notification area: there is none; the icon is accepted.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Shell_NotifyIconA(_msg: u32, _data: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Shell_NotifyIconW(_msg: u32, _data: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SHChangeNotify(_event: u32, _flags: u32, _a: usize, _b: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SHAddToRecentDocs(_flags: u32, _p: usize) {}

/// The names of the icon groups in a program, or how many there are.
unsafe extern "stdcall" fn icon_names(_m: usize, _ty: usize, name: usize, list: *mut Vec<Result<u16, Vec<u16>>>) -> i32 {
    let n = if name < 0x10000 { Ok(name as u16) } else { Err(wstr(name as *const u16).iter().copied().chain([0]).collect()) };
    unsafe { (*list).push(n) };
    1
}

const AS_DATAFILE: u32 = 2;
const RT_ICON: usize = 3;
const RT_GROUP_ICON: usize = 14;

/// A resource's bytes.
unsafe fn resource(m: usize, name: usize, ty: usize) -> Option<(*const u8, u32)> {
    unsafe {
        let r = FindResourceW(m, name, ty);
        let p = if r == 0 { 0 } else { LockResource(LoadResource(m, r)) };
        (p != 0).then(|| (p as *const u8, SizeofResource(m, r)))
    }
}

/// The icons of a program, DLL or .ico file from `index` on (negative: the
/// one with that ID), `f` given each group's (image resource finder) at a
/// size. None for `index` -1: only their number.
fn file_icons(file: &[u8], index: i32, n: u32, sizes: &[i32], mut put: impl FnMut(usize, usize, usize)) -> u32 {
    unsafe {
        let wide: Vec<u16> = crate::to_wide(file).into_iter().chain([0]).collect();
        // (An .ico file, or no such file.)
        let m = LoadLibraryExW(wide.as_ptr(), 0, AS_DATAFILE);
        if m == 0 {
            if index == -1 {
                return PrivateExtractIconsW(wide.as_ptr(), 0, 0, 0, core::ptr::null_mut(), 0, 0, 0);
            }
            let mut got = 0;
            for (k, &cx) in sizes.iter().enumerate() {
                let mut h = 0usize;
                if PrivateExtractIconsW(wide.as_ptr(), index, cx, cx, &mut h, 0, 1, 0) == 1 {
                    put(0, k, h);
                    got = 1;
                }
            }
            return got;
        }
        let mut names = Vec::new();
        EnumResourceNamesW(m, RT_GROUP_ICON, icon_names as *const () as usize, &mut names);
        let first = if index >= 0 { index as usize } else { names.iter().position(|x| *x == Ok(index.unsigned_abs() as u16)).unwrap_or(names.len()) };
        let mut got = 0;
        if index == -1 {
            got = names.len() as u32;
        } else {
            for (i, name) in names.iter().enumerate().skip(first).take(n as usize) {
                let name = match name {
                    Ok(id) => *id as usize,
                    Err(s) => s.as_ptr() as usize,
                };
                let Some((dir, _)) = resource(m, name, RT_GROUP_ICON) else { continue };
                for (k, &cx) in sizes.iter().enumerate() {
                    let id = LookupIconIdFromDirectoryEx(dir, 1, cx, cx, 0);
                    if let Some((bits, len)) = resource(m, id as usize, RT_ICON) {
                        put(i - first, k, CreateIconFromResourceEx(bits, len, 1, 0x30000, cx, cx, 0));
                    }
                }
                got += 1;
            }
        }
        FreeLibrary(m);
        got
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryExW"]
    fn LoadLibraryExW(name: *const u16, file: u32, flags: u32) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(m: usize) -> i32;
    #[link_name = "W32KERN.EnumResourceNamesW"]
    fn EnumResourceNamesW(m: usize, ty: usize, f: usize, p: *mut Vec<Result<u16, Vec<u16>>>) -> i32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(m: usize, name: usize, ty: usize) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(m: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(h: usize) -> usize;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(m: usize, r: usize) -> u32;
    #[link_name = "W32USER.LookupIconIdFromDirectoryEx"]
    fn LookupIconIdFromDirectoryEx(dir: *const u8, icon: i32, cx: i32, cy: i32, fl: u32) -> i32;
    #[link_name = "W32USER.CreateIconFromResourceEx"]
    fn CreateIconFromResourceEx(bits: *const u8, n: u32, icon: i32, ver: u32, cx: i32, cy: i32, fl: u32) -> usize;
    #[link_name = "W32USER.PrivateExtractIconsW"]
    fn PrivateExtractIconsW(f: *const u16, i: i32, cx: i32, cy: i32, icons: *mut usize, ids: usize, n: u32, fl: u32) -> u32;
}

/// ExtractIcon(hinst, file, index): index -1 asks for their number.
fn extract_icon(file: &[u8], i: i32) -> usize {
    let mut h = 0;
    let n = file_icons(file, i, 1, &[32], |_, _, icon| h = icon);
    if i == -1 { n as usize } else { h }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtractIconA(_hinst: usize, file: *const u8, i: i32) -> usize {
    extract_icon(unsafe { cstr(file) }, i)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtractIconW(_hinst: usize, file: *const u16, i: i32) -> usize {
    extract_icon(&narrow(&wstr(file)), i)
}

/// ExtractIconEx(file, index, large icons, small icons, how many of each).
fn extract_icon_ex(file: &[u8], i: i32, large: *mut usize, small: *mut usize, n: u32) -> u32 {
    for p in [large, small].into_iter().filter(|p| !p.is_null()) {
        for k in 0..n as usize {
            unsafe { *p.add(k) = 0 };
        }
    }
    if large.is_null() && small.is_null() || i == -1 {
        return file_icons(file, -1, 0, &[], |_, _, _| {});
    }
    let to: Vec<(*mut usize, i32)> = [(large, 32), (small, 16)].into_iter().filter(|p| !p.0.is_null()).collect();
    let sizes: Vec<i32> = to.iter().map(|t| t.1).collect();
    file_icons(file, i, n, &sizes, |at, k, icon| unsafe { *to[k].0.add(at) = icon })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtractIconExA(file: *const u8, i: i32, large: *mut usize, small: *mut usize, n: u32) -> u32 {
    extract_icon_ex(unsafe { cstr(file) }, i, large, small, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtractIconExW(file: *const u16, i: i32, large: *mut usize, small: *mut usize, n: u32) -> u32 {
    extract_icon_ex(&narrow(&wstr(file)), i, large, small, n)
}

/// The taskbar's groups: there is no taskbar.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCurrentProcessExplicitAppUserModelID(_id: *const u16) -> u32 {
    0
}

/// ShellAbout: a message box naming the program.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellAboutA(h: u32, app: *const u8, other: *const u8, _icon: u32) -> i32 {
    let a = unsafe { cstr(app) };
    let title = a.split(|&c| c == b'#').next().unwrap_or(a);
    let mut text = b"rs2 (OS/2 in Rust), running Windows programs.".to_vec();
    let o = unsafe { cstr(other) };
    if !o.is_empty() {
        text.extend_from_slice(b"\n\n");
        text.extend_from_slice(o);
    }
    unsafe { MessageBoxA(h, z(&text).as_ptr(), z(title).as_ptr(), 0x40) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ShellAboutW(h: u32, app: *const u16, other: *const u16, icon: u32) -> i32 {
    let a = z(&narrow(&wstr(app)));
    let o = z(&narrow(&wstr(other)));
    unsafe { ShellAboutA(h, a.as_ptr(), o.as_ptr(), icon) }
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.LoadIconA"]
    fn LoadIconA(inst: usize, name: usize) -> u32;
}

/// ExtractAssociatedIcon: the file's first icon, else Windows' last resort,
/// the standard application icon (index 0).
fn associated_icon(file: &[u8], index: *mut u16) -> usize {
    let i = if index.is_null() { 0 } else { unsafe { *index } };
    let h = extract_icon(file, i as i32);
    if h != 0 {
        return h;
    }
    if !index.is_null() {
        unsafe { *index = 0 };
    }
    // IDI_APPLICATION
    handle(unsafe { LoadIconA(0, 32512) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExtractAssociatedIconA(_hinst: usize, path: *mut u8, index: *mut u16) -> usize {
    associated_icon(unsafe { cstr(path) }, index)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExtractAssociatedIconW(_hinst: usize, path: *mut u16, index: *mut u16) -> usize {
    associated_icon(&narrow(&wstr(path)), index)
}
