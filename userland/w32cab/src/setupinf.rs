//! SETUPAPI's INF files (on crates/setupinf): SetupOpenInfFile,
//! SetupOpenAppendInfFile, SetupCloseInfFile, the INFCONTEXT calls
//! (SetupFindFirstLine, SetupFindNextLine, SetupFindNextMatchLine,
//! SetupGetLineByIndex, SetupGetLineCount, SetupGetLineText,
//! SetupGetStringField, SetupGetIntField, SetupGetFieldCount),
//! SetupSetDirectoryId, and SetupInstallFromInfSection's registry and
//! self-registration parts (AddReg, DelReg, RegisterDlls, UnregisterDlls).
//! ADVPACK's RegInstall, which Office 97's DLLs register themselves with,
//! runs the INF in their resources through these.

use alloc::boxed::Box;
use alloc::vec::Vec;
use setupinf::{parse_int, Inf, Line};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileA"]
    fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, disp: u32, flags: u32, tmpl: usize) -> usize;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: usize, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: usize, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: usize) -> i32;
    #[link_name = "W32KERN.GetFullPathNameA"]
    fn GetFullPathNameA(name: *const u8, n: u32, buf: *mut u8, part: *mut *mut u8) -> u32;
    #[link_name = "W32KERN.GetWindowsDirectoryA"]
    fn GetWindowsDirectoryA(buf: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.GetSystemDirectoryA"]
    fn GetSystemDirectoryA(buf: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.GetEnvironmentVariableA"]
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(cp: u32, flags: u32, s: *const u8, n: i32, w: *mut u16, wn: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(cp: u32, flags: u32, w: *const u16, n: i32, s: *mut u8, sn: i32, def: usize, used: usize) -> i32;
    #[link_name = "W32KERN.SetLastError"]
    fn SetLastError(e: u32);
    #[link_name = "W32KERN.MoveFileExA"]
    fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> i32;
    #[link_name = "W32KERN.WritePrivateProfileStringA"]
    fn WritePrivateProfileStringA(section: *const u8, key: *const u8, value: *const u8, file: *const u8) -> i32;
    #[link_name = "W32ADV.RegCreateKeyExA"]
    fn RegCreateKeyExA(key: usize, sub: *const u8, res: u32, class: usize, opt: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "W32ADV.RegOpenKeyExA"]
    fn RegOpenKeyExA(key: usize, sub: *const u8, opt: u32, sam: u32, out: *mut usize) -> u32;
    #[link_name = "W32ADV.RegSetValueExA"]
    fn RegSetValueExA(key: usize, name: *const u8, res: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegQueryValueExA"]
    fn RegQueryValueExA(key: usize, name: *const u8, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "W32ADV.RegDeleteValueA"]
    fn RegDeleteValueA(key: usize, name: *const u8) -> u32;
    #[link_name = "W32ADV.RegDeleteKeyA"]
    fn RegDeleteKeyA(key: usize, sub: *const u8) -> u32;
    #[link_name = "W32ADV.RegEnumKeyExA"]
    fn RegEnumKeyExA(key: usize, i: u32, name: *mut u8, n: *mut u32, res: usize, class: usize, cn: usize, ft: usize) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    fn RegCloseKey(key: usize) -> u32;
}

/// The sections of this processor's own files.
#[cfg(target_arch = "x86")]
const DISK_FILES: &[u8] = b"SourceDisksFiles.x86";
#[cfg(target_arch = "x86")]
const DISK_NAMES: &[u8] = b"SourceDisksNames.x86";
#[cfg(target_arch = "x86_64")]
const DISK_FILES: &[u8] = b"SourceDisksFiles.amd64";
#[cfg(target_arch = "x86_64")]
const DISK_NAMES: &[u8] = b"SourceDisksNames.amd64";

const INVALID_HANDLE_VALUE: usize = usize::MAX;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_LINE_NOT_FOUND: u32 = 0xe000_0102;
const ERROR_SECTION_NOT_FOUND: u32 = 0xe000_0101;
const ERROR_INVALID_DATA: u32 = 13;

// SPINST_*
const SPINST_INIFILES: u32 = 0x2;
const SPINST_REGISTRY: u32 = 0x4;
const SPINST_FILES: u32 = 0x10;
const SPINST_REGSVR: u32 = 0x100;
const SPINST_UNREGSVR: u32 = 0x200;

// FLG_ADDREG_*
const FLG_ADDREG_BINVALUETYPE: u32 = 0x1;
const FLG_ADDREG_NOCLOBBER: u32 = 0x2;
const FLG_ADDREG_DELVAL: u32 = 0x4;
const FLG_ADDREG_APPEND: u32 = 0x8;
const FLG_ADDREG_KEYONLY: u32 = 0x10;
const FLG_ADDREG_OVERWRITEONLY: u32 = 0x20;
const FLG_ADDREG_TYPE_MASK: u32 = 0xffff_0000 | FLG_ADDREG_BINVALUETYPE;
const FLG_ADDREG_TYPE_SZ: u32 = 0;
const FLG_ADDREG_TYPE_MULTI_SZ: u32 = 0x10000;
const FLG_ADDREG_TYPE_EXPAND_SZ: u32 = 0x20000;
const FLG_ADDREG_TYPE_BINARY: u32 = 0x1;
const FLG_ADDREG_TYPE_DWORD: u32 = 0x10001;
const FLG_ADDREG_TYPE_NONE: u32 = 0x20001;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const KEY_ALL_ACCESS: u32 = 0xf003f;

/// An open INF: its lines, the directory it came from (DIRID 1), and the
/// directories SetupSetDirectoryId named.
struct Hinf {
    inf: Inf,
    dir: Vec<u8>,
    dirids: Vec<(u32, Vec<u8>)>,
}

/// INFCONTEXT.
#[repr(C)]
pub struct Context {
    inf: usize,
    current: usize,
    section: u32,
    line: u32,
}

unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

fn z(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.push(0);
    v
}

/// UTF-16 to the ANSI code page.
fn narrow(w: &[u16]) -> Vec<u8> {
    if w.is_empty() {
        return Vec::new();
    }
    let n = unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, core::ptr::null_mut(), 0, 0, 0) };
    let mut v = alloc::vec![0u8; n.max(0) as usize];
    unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, v.as_mut_ptr(), n, 0, 0) };
    v
}

/// ANSI to UTF-16.
fn widen(s: &[u8]) -> Vec<u16> {
    if s.is_empty() {
        return Vec::new();
    }
    let n = unsafe { MultiByteToWideChar(0, 0, s.as_ptr(), s.len() as i32, core::ptr::null_mut(), 0) };
    let mut v = alloc::vec![0u16; n.max(0) as usize];
    unsafe { MultiByteToWideChar(0, 0, s.as_ptr(), s.len() as i32, v.as_mut_ptr(), n) };
    v
}

unsafe fn wz(p: *const u16) -> Option<Vec<u8>> {
    (!p.is_null()).then(|| z(&narrow(unsafe { wstr(p) })))
}

fn ptr(v: &Option<Vec<u8>>) -> *const u8 {
    v.as_ref().map_or(core::ptr::null(), |v| v.as_ptr())
}

unsafe fn hinf<'a>(h: usize) -> Option<&'a mut Hinf> {
    if h == 0 || h == INVALID_HANDLE_VALUE {
        unsafe { SetLastError(ERROR_INVALID_HANDLE) };
        return None;
    }
    Some(unsafe { &mut *(h as *mut Hinf) })
}

fn read_file(name: &[u8]) -> Option<Vec<u8>> {
    let n = z(name);
    // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING.
    let h = unsafe { CreateFileA(n.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let size = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let mut v = alloc::vec![0u8; size as usize];
    let mut got = 0;
    let ok = unsafe { ReadFile(h, v.as_mut_ptr(), size, &mut got, 0) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return None;
    }
    v.truncate(got as usize);
    Some(v)
}

fn dir_buf(f: unsafe extern "stdcall" fn(*mut u8, u32) -> u32) -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { f(b.as_mut_ptr(), 260) } as usize;
    b[..n.min(260)].to_vec()
}

fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut v = a.to_vec();
    if b.is_empty() {
        return v;
    }
    if !v.is_empty() && !v.ends_with(b"\\") {
        v.push(b'\\');
    }
    v.extend_from_slice(b.strip_prefix(b"\\").unwrap_or(b));
    v
}

fn env(name: &[u8]) -> Option<Vec<u8>> {
    let n = z(name);
    let mut b = [0u8; 260];
    let k = unsafe { GetEnvironmentVariableA(n.as_ptr(), b.as_mut_ptr(), 260) } as usize;
    (k > 0 && k < 260).then(|| b[..k].to_vec())
}

impl Hinf {
    /// A directory id's path (DIRID_*), or one SetupSetDirectoryId set.
    fn dirid(&self, id: i32) -> Option<Vec<u8>> {
        if let Some((_, d)) = self.dirids.iter().find(|(k, _)| *k as i32 == id) {
            return Some(d.clone());
        }
        let win = dir_buf(GetWindowsDirectoryA);
        let sys = dir_buf(GetSystemDirectoryA);
        let drive = win.get(..3).map(|d| d.to_vec()).unwrap_or_default();
        let program_files = env(b"ProgramFiles").unwrap_or_else(|| join(&drive, b"Program Files"));
        Some(match id {
            -1 => Vec::new(),
            1 => self.dir.clone(),
            10 | 25 => win,
            11 => sys,
            12 => join(&sys, b"DRIVERS"),
            17 => join(&win, b"INF"),
            18 => join(&win, b"HELP"),
            20 => join(&win, b"FONTS"),
            21 => join(&sys, b"VIEWERS"),
            23 => join(&sys, b"SPOOL\\DRIVERS\\COLOR"),
            24 | 30 | 31 => drive,
            50 => join(&win, b"SYSTEM"),
            51 => join(&sys, b"SPOOL"),
            52 => join(&sys, b"SPOOL\\DRIVERS"),
            53 => env(b"USERPROFILE").unwrap_or_else(|| win.clone()),
            54 => drive,
            16422 => program_files,
            16427 => join(&program_files, b"Common Files"),
            _ => return None,
        })
    }

    fn subst(&self, text: &[u8]) -> Vec<u8> {
        self.inf.subst(text, &|n| self.dirid(n))
    }

    /// A line's field `i` (0 its key) substituted.
    fn field(&self, line: &Line, i: usize) -> Option<Vec<u8>> {
        // Field 0 is the key; a line of one field without "=" is its own
        // key, as SETUPAPI finds it (Outlook's outlbar.inf shortcuts such
        // as "TodaysOutlook").
        if i == 0 {
            return line.match_key().map(|k| self.subst(k));
        }
        line.fields.get(i - 1).map(|f| self.subst(f))
    }

    /// A line's fields joined with commas, as SetupGetLineText gives them.
    fn text(&self, line: &Line) -> Vec<u8> {
        let mut v = Vec::new();
        for (k, f) in line.fields.iter().enumerate() {
            if k > 0 {
                v.push(b',');
            }
            v.extend_from_slice(&self.subst(f));
        }
        v
    }

    fn open_file(&mut self, name: &[u8]) -> bool {
        let Some(data) = read_file(name) else { return false };
        if self.dir.is_empty() {
            let mut full = [0u8; 260];
            let n = z(name);
            let k = unsafe { GetFullPathNameA(n.as_ptr(), 260, full.as_mut_ptr(), core::ptr::null_mut()) } as usize;
            let full = if k > 0 && k < 260 { &full[..k] } else { name };
            let cut = full.iter().rposition(|&c| c == b'\\' || c == b'/').unwrap_or(0);
            self.dir = full[..cut].to_vec();
        }
        self.inf.append(&data);
        true
    }
}

/// Where a name without a directory is looked for: as given, then the
/// Windows directory's INF folder.
fn inf_path(name: &[u8]) -> Vec<u8> {
    if name.iter().any(|&c| c == b'\\' || c == b'/' || c == b':') || read_file(name).is_some() {
        return name.to_vec();
    }
    join(&join(&dir_buf(GetWindowsDirectoryA), b"INF"), name)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupOpenInfFileA(name: *const u8, _class: *const u8, _style: u32, err_line: *mut u32) -> usize {
    if !err_line.is_null() {
        unsafe { *err_line = 0 };
    }
    let mut h = Hinf { inf: Inf::default(), dir: Vec::new(), dirids: Vec::new() };
    if !h.open_file(&inf_path(unsafe { cstr(name) })) {
        unsafe { SetLastError(ERROR_FILE_NOT_FOUND) };
        return INVALID_HANDLE_VALUE;
    }
    unsafe { SetLastError(0) };
    Box::into_raw(Box::new(h)) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupOpenInfFileW(name: *const u16, class: *const u16, style: u32, err_line: *mut u32) -> usize {
    let n = unsafe { wz(name) };
    let c = unsafe { wz(class) };
    unsafe { SetupOpenInfFileA(ptr(&n), ptr(&c), style, err_line) }
}

/// Append a file, or with none the ones its `[Version]` LayoutFile names.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupOpenAppendInfFileA(name: *const u8, h: usize, err_line: *mut u32) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return 0 };
    if !err_line.is_null() {
        unsafe { *err_line = 0 };
    }
    let names: Vec<Vec<u8>> = if name.is_null() {
        let Some(s) = inf.inf.section(b"Version") else { return 1 };
        let Some(l) = inf.inf.find(s, 0, b"LayoutFile") else { return 1 };
        inf.inf.sections[s].lines[l].fields.iter().map(|f| inf.subst(f)).collect()
    } else {
        alloc::vec![unsafe { cstr(name) }.to_vec()]
    };
    for n in names {
        if !inf.open_file(&inf_path(&n)) {
            unsafe { SetLastError(ERROR_FILE_NOT_FOUND) };
            return 0;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupOpenAppendInfFileW(name: *const u16, h: usize, err_line: *mut u32) -> i32 {
    let n = unsafe { wz(name) };
    unsafe { SetupOpenAppendInfFileA(ptr(&n), h, err_line) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupCloseInfFile(h: usize) {
    if h != 0 && h != INVALID_HANDLE_VALUE {
        drop(unsafe { Box::from_raw(h as *mut Hinf) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupSetDirectoryIdA(h: usize, id: u32, dir: *const u8) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return 0 };
    inf.dirids.retain(|(k, _)| *k != id);
    if !dir.is_null() && id != 0 {
        inf.dirids.push((id, unsafe { cstr(dir) }.to_vec()));
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupSetDirectoryIdW(h: usize, id: u32, dir: *const u16) -> i32 {
    let d = unsafe { wz(dir) };
    unsafe { SetupSetDirectoryIdA(h, id, ptr(&d)) }
}

fn set_context(ctx: *mut Context, h: usize, s: usize, l: usize) -> i32 {
    if !ctx.is_null() {
        unsafe { *ctx = Context { inf: h, current: h, section: s as u32, line: l as u32 } };
    }
    unsafe { SetLastError(0) };
    1
}

fn not_found() -> i32 {
    unsafe { SetLastError(ERROR_LINE_NOT_FOUND) };
    0
}

unsafe fn find_first(h: usize, section: &[u8], key: Option<&[u8]>, ctx: *mut Context) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return 0 };
    let Some(s) = inf.inf.section(section) else { return not_found() };
    let l = match key {
        Some(k) => inf.inf.find(s, 0, k),
        None => (!inf.inf.sections[s].lines.is_empty()).then_some(0),
    };
    match l {
        Some(l) => set_context(ctx, h, s, l),
        None => not_found(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupFindFirstLineA(h: usize, section: *const u8, key: *const u8, ctx: *mut Context) -> i32 {
    let key = (!key.is_null()).then(|| unsafe { cstr(key) });
    unsafe { find_first(h, cstr(section), key, ctx) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupFindFirstLineW(h: usize, section: *const u16, key: *const u16, ctx: *mut Context) -> i32 {
    let s = narrow(unsafe { wstr(section) });
    let k = (!key.is_null()).then(|| narrow(unsafe { wstr(key) }));
    unsafe { find_first(h, &s, k.as_deref(), ctx) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupFindNextLine(from: *const Context, to: *mut Context) -> i32 {
    if from.is_null() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    let c = unsafe { &*from };
    let Some(inf) = (unsafe { hinf(c.inf) }) else { return 0 };
    let n = inf.inf.sections.get(c.section as usize).map_or(0, |s| s.lines.len());
    if (c.line as usize) + 1 >= n {
        return not_found();
    }
    set_context(to, c.inf, c.section as usize, c.line as usize + 1)
}

unsafe fn next_match(from: *const Context, key: Option<&[u8]>, to: *mut Context) -> i32 {
    if from.is_null() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    let c = unsafe { &*from };
    let Some(key) = key else { return unsafe { SetupFindNextLine(from, to) } };
    let Some(inf) = (unsafe { hinf(c.inf) }) else { return 0 };
    match inf.inf.find(c.section as usize, c.line as usize + 1, key) {
        Some(l) => set_context(to, c.inf, c.section as usize, l),
        None => not_found(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupFindNextMatchLineA(from: *const Context, key: *const u8, to: *mut Context) -> i32 {
    let key = (!key.is_null()).then(|| unsafe { cstr(key) });
    unsafe { next_match(from, key, to) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupFindNextMatchLineW(from: *const Context, key: *const u16, to: *mut Context) -> i32 {
    let key = (!key.is_null()).then(|| narrow(unsafe { wstr(key) }));
    unsafe { next_match(from, key.as_deref(), to) }
}

unsafe fn line_by_index(h: usize, section: &[u8], index: u32, ctx: *mut Context) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return 0 };
    let Some(s) = inf.inf.section(section) else { return not_found() };
    if index as usize >= inf.inf.sections[s].lines.len() {
        return not_found();
    }
    set_context(ctx, h, s, index as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineByIndexA(h: usize, section: *const u8, index: u32, ctx: *mut Context) -> i32 {
    unsafe { line_by_index(h, cstr(section), index, ctx) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineByIndexW(h: usize, section: *const u16, index: u32, ctx: *mut Context) -> i32 {
    let s = narrow(unsafe { wstr(section) });
    unsafe { line_by_index(h, &s, index, ctx) }
}

unsafe fn line_count(h: usize, section: &[u8]) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return -1 };
    match inf.inf.section(section) {
        Some(s) => inf.inf.sections[s].lines.len() as i32,
        None => {
            unsafe { SetLastError(ERROR_SECTION_NOT_FOUND) };
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineCountA(h: usize, section: *const u8) -> i32 {
    unsafe { line_count(h, cstr(section)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineCountW(h: usize, section: *const u16) -> i32 {
    let s = narrow(unsafe { wstr(section) });
    unsafe { line_count(h, &s) }
}

/// The line a context names, and its INF.
unsafe fn context_line<'a>(c: *const Context) -> Option<(&'a Hinf, &'a Line)> {
    if c.is_null() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return None;
    }
    let c = unsafe { &*c };
    let inf = unsafe { hinf(c.inf) }?;
    let line = inf.inf.line(c.section as usize, c.line as usize);
    if line.is_none() {
        not_found();
    }
    Some((inf, line?))
}

/// Give `s` (and its NUL) to a caller's buffer of `size` characters.
unsafe fn give<T: Copy + Default>(s: &[T], buf: *mut T, size: u32, required: *mut u32) -> i32 {
    let n = s.len() as u32 + 1;
    if !required.is_null() {
        unsafe { *required = n };
    }
    if buf.is_null() {
        if size != 0 {
            unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
            return 0;
        }
        unsafe { SetLastError(0) };
        return 1;
    }
    if size < n {
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = T::default();
        SetLastError(0);
    }
    1
}

/// SetupGetLineText's text: a context's line, or the one `section` and
/// `key` find.
unsafe fn line_text(ctx: *const Context, h: usize, section: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    if !ctx.is_null() {
        let (inf, line) = unsafe { context_line(ctx) }?;
        return Some(inf.text(line));
    }
    let inf = unsafe { hinf(h) }?;
    let Some(s) = inf.inf.section(section) else {
        not_found();
        return None;
    };
    let Some(l) = inf.inf.find(s, 0, key) else {
        not_found();
        return None;
    };
    Some(inf.text(&inf.inf.sections[s].lines[l]))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineTextA(ctx: *const Context, h: usize, section: *const u8, key: *const u8, buf: *mut u8, size: u32, required: *mut u32) -> i32 {
    match unsafe { line_text(ctx, h, cstr(section), cstr(key)) } {
        Some(t) => unsafe { give(&t, buf, size, required) },
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetLineTextW(ctx: *const Context, h: usize, section: *const u16, key: *const u16, buf: *mut u16, size: u32, required: *mut u32) -> i32 {
    let s = narrow(unsafe { wstr(section) });
    let k = narrow(unsafe { wstr(key) });
    match unsafe { line_text(ctx, h, &s, &k) } {
        Some(t) => unsafe { give(&widen(&t), buf, size, required) },
        None => 0,
    }
}

unsafe fn string_field(ctx: *const Context, i: u32) -> Option<Vec<u8>> {
    let (inf, line) = unsafe { context_line(ctx) }?;
    let f = inf.field(line, i as usize);
    if f.is_none() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
    }
    f
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetStringFieldA(ctx: *const Context, i: u32, buf: *mut u8, size: u32, required: *mut u32) -> i32 {
    match unsafe { string_field(ctx, i) } {
        Some(t) => unsafe { give(&t, buf, size, required) },
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetStringFieldW(ctx: *const Context, i: u32, buf: *mut u16, size: u32, required: *mut u32) -> i32 {
    match unsafe { string_field(ctx, i) } {
        Some(t) => unsafe { give(&widen(&t), buf, size, required) },
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetIntField(ctx: *const Context, i: u32, out: *mut i32) -> i32 {
    let Some(t) = (unsafe { string_field(ctx, i) }) else { return 0 };
    match parse_int(&t) {
        Some(v) => {
            if !out.is_null() {
                unsafe { *out = v };
            }
            1
        }
        None => {
            unsafe { SetLastError(ERROR_INVALID_DATA) };
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupGetFieldCount(ctx: *const Context) -> u32 {
    match unsafe { context_line(ctx) } {
        Some((_, line)) => line.fields.len() as u32,
        None => 0,
    }
}

// ---- SetupInstallFromInfSection ----

fn root_key(name: &[u8], relative: usize) -> Option<usize> {
    let n = name.to_ascii_uppercase();
    Some(match &n[..] {
        b"HKCR" | b"HKEY_CLASSES_ROOT" => 0x8000_0000,
        b"HKCU" | b"HKEY_CURRENT_USER" => 0x8000_0001,
        b"HKLM" | b"HKEY_LOCAL_MACHINE" => 0x8000_0002,
        b"HKU" | b"HKEY_USERS" => 0x8000_0003,
        b"HKR" if relative != 0 => relative,
        _ => return None,
    })
}

/// Delete a key and everything under it.
fn delete_tree(root: usize, sub: &[u8]) {
    let s = z(sub);
    let mut k = 0usize;
    if unsafe { RegOpenKeyExA(root, s.as_ptr(), 0, KEY_ALL_ACCESS, &mut k) } == 0 {
        loop {
            let mut name = [0u8; 260];
            let mut n = 260u32;
            if unsafe { RegEnumKeyExA(k, 0, name.as_mut_ptr(), &mut n, 0, 0, 0, 0) } != 0 {
                break;
            }
            let child = join(sub, &name[..n as usize]);
            let before = child.clone();
            delete_tree(root, &child);
            // A key that would not go: stop rather than loop.
            let mut again = [0u8; 260];
            let mut m = 260u32;
            if unsafe { RegEnumKeyExA(k, 0, again.as_mut_ptr(), &mut m, 0, 0, 0, 0) } == 0 && join(sub, &again[..m as usize]) == before {
                break;
            }
        }
        unsafe { RegCloseKey(k) };
    }
    unsafe { RegDeleteKeyA(root, s.as_ptr()) };
}

/// Bytes from fields written as hexadecimal ("01,ab,...").
fn hex_bytes(fields: &[Vec<u8>]) -> Vec<u8> {
    fields
        .iter()
        .filter_map(|f| {
            let t = f.trim_ascii();
            if t.is_empty() {
                return None;
            }
            u8::from_str_radix(core::str::from_utf8(t).ok()?, 16).ok()
        })
        .collect()
}

/// One AddReg line: root, subkey, value name, flags, value...
fn add_reg(inf: &Hinf, line: &Line, relative: usize) {
    let f: Vec<Vec<u8>> = line.fields.iter().map(|x| inf.subst(x)).collect();
    let Some(root) = f.first().and_then(|r| root_key(r, relative)) else { return };
    let sub = f.get(1).cloned().unwrap_or_default();
    let name = f.get(2).cloned();
    let flags = f.get(3).and_then(|x| parse_int(x)).unwrap_or(0) as u32;
    let values = if f.len() > 4 { &f[4..] } else { &[][..] };
    let sz = z(&sub);
    let mut key = 0usize;
    if flags & FLG_ADDREG_DELVAL != 0 {
        if unsafe { RegOpenKeyExA(root, sz.as_ptr(), 0, KEY_ALL_ACCESS, &mut key) } == 0 {
            let n = z(name.as_deref().unwrap_or(b""));
            unsafe {
                RegDeleteValueA(key, n.as_ptr());
                RegCloseKey(key);
            }
        }
        return;
    }
    if flags & FLG_ADDREG_OVERWRITEONLY != 0 {
        if unsafe { RegOpenKeyExA(root, sz.as_ptr(), 0, KEY_ALL_ACCESS, &mut key) } != 0 {
            return;
        }
    } else {
        let mut disp = 0;
        if unsafe { RegCreateKeyExA(root, sz.as_ptr(), 0, 0, 0, KEY_ALL_ACCESS, 0, &mut key, &mut disp) } != 0 {
            return;
        }
    }
    let n = z(name.as_deref().unwrap_or(b""));
    let exists = || {
        let mut t = 0;
        let mut size = 0u32;
        unsafe { RegQueryValueExA(key, n.as_ptr(), 0, &mut t, core::ptr::null_mut(), &mut size) == 0 }
    };
    let skip = flags & FLG_ADDREG_KEYONLY != 0
        || (flags & FLG_ADDREG_NOCLOBBER != 0 && exists())
        || (flags & FLG_ADDREG_OVERWRITEONLY != 0 && !exists())
        // A string with neither a name nor a value: the key alone.
        || (flags & FLG_ADDREG_TYPE_MASK == FLG_ADDREG_TYPE_SZ && values.is_empty() && name.as_deref().is_none_or(|n| n.is_empty()));
    if !skip {
        let (ty, data): (u32, Vec<u8>) = match flags & FLG_ADDREG_TYPE_MASK {
            FLG_ADDREG_TYPE_SZ => (REG_SZ, z(values.first().map_or(&[][..], |v| v))),
            FLG_ADDREG_TYPE_EXPAND_SZ => (REG_EXPAND_SZ, z(values.first().map_or(&[][..], |v| v))),
            FLG_ADDREG_TYPE_MULTI_SZ => {
                let mut d = Vec::new();
                if flags & FLG_ADDREG_APPEND != 0 {
                    let mut size = 0u32;
                    let mut t = 0;
                    if unsafe { RegQueryValueExA(key, n.as_ptr(), 0, &mut t, core::ptr::null_mut(), &mut size) } == 0 && t == REG_MULTI_SZ {
                        let mut old = alloc::vec![0u8; size as usize];
                        unsafe { RegQueryValueExA(key, n.as_ptr(), 0, &mut t, old.as_mut_ptr(), &mut size) };
                        for s in old.split(|&c| c == 0).filter(|s| !s.is_empty()) {
                            if !values.iter().any(|v| v.eq_ignore_ascii_case(s)) {
                                d.extend_from_slice(s);
                                d.push(0);
                            }
                        }
                    }
                }
                for v in values.iter().filter(|v| !v.is_empty()) {
                    d.extend_from_slice(v);
                    d.push(0);
                }
                d.push(0);
                (REG_MULTI_SZ, d)
            }
            FLG_ADDREG_TYPE_DWORD if values.len() <= 1 => {
                let v = values.first().and_then(|v| parse_int(v)).unwrap_or(0);
                (REG_DWORD, v.to_le_bytes().to_vec())
            }
            FLG_ADDREG_TYPE_DWORD => (REG_DWORD, hex_bytes(values)),
            FLG_ADDREG_TYPE_NONE => (0, hex_bytes(values)),
            t if t & FLG_ADDREG_BINVALUETYPE != 0 => {
                let ty = if t == FLG_ADDREG_TYPE_BINARY { REG_BINARY } else { t >> 16 };
                (ty, hex_bytes(values))
            }
            _ => (REG_SZ, z(values.first().map_or(&[][..], |v| v))),
        };
        unsafe { RegSetValueExA(key, n.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) };
    }
    unsafe { RegCloseKey(key) };
}

/// One DelReg line: root, subkey[, value name]: the value, or the key and
/// what is under it.
fn del_reg(inf: &Hinf, line: &Line, relative: usize) {
    let f: Vec<Vec<u8>> = line.fields.iter().map(|x| inf.subst(x)).collect();
    let Some(root) = f.first().and_then(|r| root_key(r, relative)) else { return };
    let sub = f.get(1).cloned().unwrap_or_default();
    match f.get(2) {
        Some(name) => {
            let mut key = 0usize;
            let sz = z(&sub);
            if unsafe { RegOpenKeyExA(root, sz.as_ptr(), 0, KEY_ALL_ACCESS, &mut key) } == 0 {
                let n = z(name);
                unsafe {
                    RegDeleteValueA(key, n.as_ptr());
                    RegCloseKey(key);
                }
            }
        }
        None => delete_tree(root, &sub),
    }
}

/// One RegisterDlls/UnregisterDlls line: dirid, subdirectory, file, flags.
fn register_dll(inf: &Hinf, line: &Line, register: bool) -> bool {
    let f: Vec<Vec<u8>> = line.fields.iter().map(|x| inf.subst(x)).collect();
    let dir = f.first().and_then(|d| parse_int(d)).and_then(|d| inf.dirid(d)).unwrap_or_default();
    let path = join(&join(&dir, f.get(1).map_or(&[][..], |v| v)), f.get(2).map_or(&[][..], |v| v));
    let flags = f.get(3).and_then(|x| parse_int(x)).unwrap_or(1);
    // FLG_REGSVR_DLLREGISTER.
    if flags & 1 == 0 {
        return true;
    }
    let p = z(&path);
    let h = unsafe { LoadLibraryA(p.as_ptr()) };
    if h == 0 {
        return false;
    }
    let name: &[u8] = if register { b"DllRegisterServer\0" } else { b"DllUnregisterServer\0" };
    let f = unsafe { GetProcAddress(h, name.as_ptr()) };
    let ok = f != 0 && unsafe { core::mem::transmute::<usize, unsafe extern "stdcall" fn() -> i32>(f)() } >= 0;
    unsafe { FreeLibrary(h) };
    ok
}

/// The sections an install section's `key = a, b` line names.
fn named_sections(inf: &Hinf, s: usize, key: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(l) = inf.inf.find(s, from, key) {
        for name in &inf.inf.sections[s].lines[l].fields {
            if let Some(t) = inf.inf.section(&inf.subst(name)) {
                out.push(t);
            }
        }
        from = l + 1;
    }
    out
}

/// A line's key (if any) and fields, substituted, as one list.
fn all_fields(inf: &Hinf, line: &Line) -> Vec<Vec<u8>> {
    line.key.iter().chain(line.fields.iter()).map(|f| inf.subst(f)).collect()
}

/// The first line keyed `key` in the first of `sections` that has one
/// (`[SourceDisksFiles.x86]` before `[SourceDisksFiles]`).
fn keyed<'a>(inf: &'a Hinf, sections: &[&[u8]], key: &[u8]) -> Option<&'a Line> {
    for name in sections {
        if let Some(s) = inf.inf.section(name) {
            if let Some(l) = inf.inf.find(s, 0, key) {
                return inf.inf.line(s, l);
            }
        }
    }
    None
}

/// Where a copy section's files go: `[DestinationDirs]`' line for it,
/// else its DefaultDestDir, else the Windows directory.
fn dest_dir(inf: &Hinf, section: &[u8]) -> Vec<u8> {
    let line = keyed(inf, &[b"DestinationDirs"], section).or_else(|| keyed(inf, &[b"DestinationDirs"], b"DefaultDestDir"));
    let Some(line) = line else { return dir_buf(GetWindowsDirectoryA) };
    let f: Vec<Vec<u8>> = line.fields.iter().map(|x| inf.subst(x)).collect();
    let dir = f.first().and_then(|d| parse_int(d)).and_then(|d| inf.dirid(d)).unwrap_or_else(|| dir_buf(GetWindowsDirectoryA));
    join(&dir, f.get(1).map_or(&[][..], |v| v))
}

/// Where a source file is: the root, the disk's path from
/// `[SourceDisksNames]`, the subdirectory from `[SourceDisksFiles]`.
fn source_of(inf: &Hinf, root: &[u8], file: &[u8]) -> Vec<u8> {
    let mut dir = root.to_vec();
    if let Some(line) = keyed(inf, &[DISK_FILES, b"SourceDisksFiles"], file) {
        let f: Vec<Vec<u8>> = line.fields.iter().map(|x| inf.subst(x)).collect();
        if let Some(disk) = f.first().filter(|d| !d.is_empty()) {
            if let Some(dl) = keyed(inf, &[DISK_NAMES, b"SourceDisksNames"], disk) {
                let df: Vec<Vec<u8>> = dl.fields.iter().map(|x| inf.subst(x)).collect();
                if let Some(path) = df.get(3).filter(|p| !p.is_empty()) {
                    dir = join(&dir, path);
                }
            }
        }
        if let Some(sub) = f.get(1).filter(|p| !p.is_empty()) {
            dir = join(&dir, sub);
        }
    }
    join(&dir, file)
}

/// CopyFiles, DelFiles and RenFiles of an install section, queued and
/// committed with the caller's callback (the default one without).
unsafe fn install_files(inf: &Hinf, s: usize, source: &[u8], copy_flags: u32, owner: usize, cb: usize, ctx: usize) -> bool {
    let root = if source.is_empty() { inf.dir.clone() } else { source.to_vec() };
    let q = crate::setupapi::SetupOpenFileQueue();
    let mut renames: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for (key, kind) in [(&b"DelFiles"[..], 0), (&b"CopyFiles"[..], 1), (&b"RenFiles"[..], 2)] {
        let mut from = 0;
        while let Some(l) = inf.inf.find(s, from, key) {
            from = l + 1;
            for name in &inf.inf.sections[s].lines[l].fields {
                let name = inf.subst(name);
                if name.is_empty() {
                    continue;
                }
                // CopyFiles=@file: the one file, to DefaultDestDir.
                if let Some(file) = name.strip_prefix(b"@") {
                    if kind == 1 {
                        let src = z(&source_of(inf, &root, file));
                        let dir = z(&dest_dir(inf, b"DefaultDestDir"));
                        unsafe { crate::setupapi::SetupQueueCopyA(q, src.as_ptr(), core::ptr::null(), c"".as_ptr() as *const u8, core::ptr::null(), core::ptr::null(), dir.as_ptr(), z(file).as_ptr(), copy_flags) };
                    }
                    continue;
                }
                let Some(t) = inf.inf.section(&name) else { continue };
                let dir = dest_dir(inf, &name);
                for line in &inf.inf.sections[t].lines {
                    let f = all_fields(inf, line);
                    let Some(target) = f.first().filter(|x| !x.is_empty()) else { continue };
                    match kind {
                        0 => {
                            let d = z(&dir);
                            unsafe { crate::setupapi::SetupQueueDeleteA(q, d.as_ptr(), z(target).as_ptr()) };
                        }
                        1 => {
                            let file = f.get(1).filter(|x| !x.is_empty()).unwrap_or(target);
                            let flags = f.get(3).and_then(|x| parse_int(x)).unwrap_or(0) as u32;
                            // COPYFLG_NO_OVERWRITE, COPYFLG_REPLACEONLY.
                            let mut style = copy_flags;
                            if flags & 0x10 != 0 {
                                style |= 0x8;
                            }
                            if flags & 0x400 != 0 {
                                style |= 0x2;
                            }
                            let src = z(&source_of(inf, &root, file));
                            let d = z(&dir);
                            unsafe { crate::setupapi::SetupQueueCopyA(q, src.as_ptr(), core::ptr::null(), c"".as_ptr() as *const u8, core::ptr::null(), core::ptr::null(), d.as_ptr(), z(target).as_ptr(), style) };
                        }
                        _ => {
                            if let Some(old) = f.get(1).filter(|x| !x.is_empty()) {
                                renames.push((join(&dir, old), join(&dir, target)));
                            }
                        }
                    }
                }
            }
        }
    }
    let cb = (cb != 0).then(|| unsafe { core::mem::transmute::<usize, crate::setupapi::Callback>(cb) });
    let ok = unsafe { crate::setupapi::SetupCommitFileQueueA(owner, q, cb, ctx as *mut u8) } != 0;
    crate::setupapi::SetupCloseFileQueue(q);
    for (old, new) in renames {
        // MOVEFILE_REPLACE_EXISTING
        unsafe { MoveFileExA(z(&old).as_ptr(), z(&new).as_ptr(), 1) };
    }
    ok
}

/// UpdateInis: ini file, section, old entry, new entry, flags. The new
/// entry (`key=value`) is written; an old one alone is removed.
fn update_inis(inf: &Hinf, s: usize) {
    for t in named_sections(inf, s, b"UpdateInis") {
        for line in &inf.inf.sections[t].lines {
            let f = all_fields(inf, line);
            let (Some(file), Some(section)) = (f.first(), f.get(1)) else { continue };
            let path = if file.iter().any(|&c| c == b'\\' || c == b':') { file.clone() } else { join(&dir_buf(GetWindowsDirectoryA), file) };
            let (pz, sz) = (z(&path), z(section));
            let entry = |e: &[u8]| -> (Vec<u8>, Vec<u8>) {
                match e.iter().position(|&c| c == b'=') {
                    Some(i) => (e[..i].trim_ascii().to_vec(), e[i + 1..].trim_ascii().to_vec()),
                    None => (e.trim_ascii().to_vec(), Vec::new()),
                }
            };
            match (f.get(2).filter(|x| !x.is_empty()), f.get(3).filter(|x| !x.is_empty())) {
                (_, Some(new)) => {
                    let (k, v) = entry(new);
                    unsafe { WritePrivateProfileStringA(sz.as_ptr(), z(&k).as_ptr(), z(&v).as_ptr(), pz.as_ptr()) };
                }
                (Some(old), None) => {
                    let (k, _) = entry(old);
                    if k != b"*" {
                        unsafe { WritePrivateProfileStringA(sz.as_ptr(), z(&k).as_ptr(), core::ptr::null(), pz.as_ptr()) };
                    }
                }
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn install(h: usize, section: &[u8], flags: u32, relative: usize, source: &[u8], copy_flags: u32, owner: usize, cb: usize, ctx: usize) -> i32 {
    let Some(inf) = (unsafe { hinf(h) }) else { return 0 };
    let Some(s) = inf.inf.section(section) else {
        unsafe { SetLastError(ERROR_SECTION_NOT_FOUND) };
        return 0;
    };
    if flags & SPINST_FILES != 0 && !unsafe { install_files(inf, s, source, copy_flags, owner, cb, ctx) } {
        return 0;
    }
    if flags & SPINST_INIFILES != 0 {
        update_inis(inf, s);
    }
    if flags & SPINST_REGISTRY != 0 {
        for t in named_sections(inf, s, b"DelReg") {
            for line in &inf.inf.sections[t].lines {
                del_reg(inf, line, relative);
            }
        }
        for t in named_sections(inf, s, b"AddReg") {
            for line in &inf.inf.sections[t].lines {
                add_reg(inf, line, relative);
            }
        }
    }
    for (bit, key, register) in [(SPINST_UNREGSVR, &b"UnregisterDlls"[..], false), (SPINST_REGSVR, &b"RegisterDlls"[..], true)] {
        if flags & bit == 0 {
            continue;
        }
        for t in named_sections(inf, s, key) {
            for line in &inf.inf.sections[t].lines {
                register_dll(inf, line, register);
            }
        }
    }
    unsafe { SetLastError(0) };
    1
}

/// An install section's files (CopyFiles, DelFiles, RenFiles), INI files
/// (UpdateInis), registry and self-registration (profile items, INI
/// fields and the like are not done here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupInstallFromInfSectionA(
    owner: usize,
    h: usize,
    section: *const u8,
    flags: u32,
    relative: usize,
    source: *const u8,
    copy_flags: u32,
    cb: usize,
    ctx: usize,
    _devinfo: usize,
    _devdata: usize,
) -> i32 {
    unsafe { install(h, cstr(section), flags, relative, cstr(source), copy_flags, owner, cb, ctx) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupInstallFromInfSectionW(
    owner: usize,
    h: usize,
    section: *const u16,
    flags: u32,
    relative: usize,
    source: *const u16,
    copy_flags: u32,
    _cb: usize,
    _ctx: usize,
    _devinfo: usize,
    _devdata: usize,
) -> i32 {
    // The W callback gets wide FILEPATHS: the default one is used.
    let s = narrow(unsafe { wstr(section) });
    let src = narrow(unsafe { wstr(source) });
    unsafe { install(h, &s, flags, relative, &src, copy_flags, owner, 0, 0) }
}
