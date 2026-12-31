//! VERSION.DLL: GetFileVersionInfoSize, GetFileVersionInfo and
//! VerQueryValue (A and W). A PE file's version is its RT_VERSION
//! resource, read from the file. The Windows system DLLs rs2 stands in
//! for (COMCTL32, USER32, ... with no file of that name) get one made
//! here: Windows XP's version (5.1.2600), COMCTL32 5.81 (the common
//! controls of Windows 2000 / IE 5, which programs check for: Delphi 7
//! wants 4.71).
//!
//! GetFileVersionInfoSize asks for twice the resource plus a little, as
//! Windows' does: VerQueryValueA puts the ANSI copies of strings there.

use alloc::vec::Vec;

use crate::text::{from_wide, to_wide};
use crate::{cstr, err, fail, wstr, FALSE, TRUE};

const RT_VERSION: u32 = 16;

fn read_file(path: &[u8]) -> Option<Vec<u8>> {
    let p = crate::z(path);
    let (mut hf, mut action) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS, OPEN_SHARE_DENYNONE | OPEN_ACCESS_READONLY.
    if unsafe { os2::DosOpen(p.as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 65536];
    loop {
        let mut got = 0u32;
        if unsafe { os2::DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut got) } != 0 || got == 0 {
            break;
        }
        out.extend_from_slice(&buf[..got as usize]);
        if out.len() > 64 << 20 {
            break;
        }
    }
    unsafe { os2::DosClose(hf) };
    Some(out)
}

/// An open file, read through a window: the headers and resource
/// directories are read a few bytes at a time.
struct File {
    hf: u32,
    at: usize,
    window: Vec<u8>,
}

impl File {
    fn open(path: &[u8]) -> Option<File> {
        let p = crate::z(path);
        let (mut hf, mut action) = (0u32, 0u32);
        // As read_file.
        (unsafe { os2::DosOpen(p.as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) } == 0).then(|| File { hf, at: 0, window: Vec::new() })
    }

    /// `n` bytes at `o`; None past the end.
    fn bytes(&mut self, o: usize, n: usize) -> Option<Vec<u8>> {
        let end = o.checked_add(n)?;
        if o < self.at || end > self.at + self.window.len() {
            let (mut at, mut got) = (0u32, 0u32);
            let mut w = alloc::vec![0u8; n.max(4096)];
            // FILE_BEGIN.
            if unsafe { os2::DosSetFilePtr(self.hf, i32::try_from(o).ok()?, 0, &mut at) } != 0
                || unsafe { os2::DosRead(self.hf, w.as_mut_ptr(), w.len() as u32, &mut got) } != 0
            {
                return None;
            }
            w.truncate(got as usize);
            (self.at, self.window) = (o, w);
        }
        Some(self.window.get(o - self.at..end - self.at)?.to_vec())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { os2::DosClose(self.hf) };
    }
}

fn u16_at(f: &mut File, o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(f.bytes(o, 2)?.try_into().ok()?))
}

fn u32_at(f: &mut File, o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(f.bytes(o, 4)?.try_into().ok()?))
}

/// The RT_VERSION resource of a PE file. Only what leads to it is read:
/// installers look at their own version, and can be hundreds of MB.
fn pe_version(f: &mut File) -> Option<Vec<u8>> {
    let pe = u32_at(f, 0x3c)? as usize;
    if u32_at(f, pe)? != u32::from_le_bytes(*b"PE\0\0") {
        return None;
    }
    let nsec = u16_at(f, pe + 6)? as usize;
    let opt = pe + 24;
    let optsize = u16_at(f, pe + 20)? as usize;
    let dd = match u16_at(f, opt)? {
        0x10b => opt + 96,
        0x20b => opt + 112,
        _ => return None,
    };
    let rsrc = u32_at(f, dd + 2 * 8)?;
    if rsrc == 0 {
        return None;
    }
    let secs = opt + optsize;
    let off = |f: &mut File, rva: u32| -> Option<usize> {
        (0..nsec).find_map(|i| {
            let s = secs + 40 * i;
            let (vs, va, raw, ptr) = (u32_at(f, s + 8)?, u32_at(f, s + 12)?, u32_at(f, s + 16)?, u32_at(f, s + 20)?);
            (rva >= va && rva < va + vs.max(raw)).then(|| (ptr + rva - va) as usize)
        })
    };
    let root = off(f, rsrc)?;
    // The first entry with id `want` (or the first of any) of a directory.
    let entry = |f: &mut File, dir: usize, want: Option<u32>| -> Option<u32> {
        let n = u16_at(f, dir + 12)? as usize + u16_at(f, dir + 14)? as usize;
        (0..n).map(|i| dir + 16 + 8 * i).find_map(|e| {
            let id = u32_at(f, e)?;
            (want.is_none() || want == Some(id)).then(|| u32_at(f, e + 4)).flatten()
        })
    };
    let t = entry(f, root, Some(RT_VERSION))?;
    let n = entry(f, root + (t & 0x7fff_ffff) as usize, None)?;
    let l = entry(f, root + (n & 0x7fff_ffff) as usize, None)?;
    let de = root + (l & 0x7fff_ffff) as usize;
    let (rva, size) = (u32_at(f, de)?, u32_at(f, de + 4)? as usize);
    let o = off(f, rva)?;
    // A version is a few KB.
    (size <= 1 << 20).then(|| f.bytes(o, size)).flatten()
}

/// A VS_VERSIONINFO node (Unicode): key, value, children.
fn node(key: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = alloc::vec![0u8; 6];
    for c in key.encode_utf16().chain(core::iter::once(0)) {
        b.extend_from_slice(&c.to_le_bytes());
    }
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.extend_from_slice(value);
    for c in children {
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b.extend_from_slice(c);
    }
    let len = b.len() as u16;
    let vlen = if text { value.len() / 2 } else { value.len() } as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b[2..4].copy_from_slice(&vlen.to_le_bytes());
    b[4..6].copy_from_slice(&(text as u16).to_le_bytes());
    b
}

fn wtext(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(core::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Whether this program is a Chromium: that takes the version of Windows
/// from KERNEL32's, whatever GetVersionEx says, and ends when it is below
/// 10. (Not for all: Java would name the system so and IntelliJ draw its
/// frame Windows 10's way.)
fn chromium() -> bool {
    cfg!(target_arch = "x86_64") && [&b"CHROME_ELF.DLL\0"[..], b"LIBCEF.DLL\0"].iter().any(|m| unsafe { crate::process::GetModuleHandleA(m.as_ptr()) } != 0)
}

/// The version resource of a Windows DLL rs2 stands in for.
fn made_version(base: &[u8], ext: &str) -> Vec<u8> {
    let (ms, ls, text) = match base {
        b"COMCTL32" => (5 << 16 | 81, 4704 << 16 | 1100, "5.81.4704.1100"),
        // Windows Installer 4.5 with its update, as W32MSI's
        // DllGetVersion says (Visual Studio 2010's setup installs
        // Microsoft's over an older one).
        b"MSI" | b"MSIEXEC" => (4 << 16 | 5, 6001 << 16 | 22299, "4.5.6001.22299"),
        // The Windows Imaging Component as Windows XP gets it (.NET 4's
        // setup looks at it).
        b"WINDOWSCODECS" | b"WINDOWSCODECSEXT" => (6 << 16, 6001 << 16 | 17009, "6.0.6001.17009"),
        b"MSXML6" => (6 << 16 | 20, 1103 << 16, "6.20.1103.0"),
        b"GDIPLUS" => (5 << 16 | 1, 3102 << 16 | 5512, "5.1.3102.5512"),
        b"KERNEL32" | b"KERNELBASE" if chromium() => (10 << 16, 19041 << 16 | 1, "10.0.19041.1"),
        // (Java's System.getProperty("os.version") is KERNEL32's.)
        _ if cfg!(target_arch = "x86_64") => (6 << 16 | 1, 7601 << 16 | 17514, "6.1.7601.17514"),
        _ => (5 << 16 | 1, 2600 << 16, "5.1.2600.0"),
    };
    let name = alloc::string::String::from_utf8_lossy(base).to_ascii_lowercase() + ext;
    let mut fixed = Vec::new();
    for v in [0xfeef_04bdu32, 0x1_0000, ms, ls, ms, ls, 0x3f, 0, 0x4_0004, 2, 0, 0, 0] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }
    let strings = [
        node("CompanyName", &wtext("rs2"), true, &[]),
        node("FileDescription", &wtext(&name), true, &[]),
        node("FileVersion", &wtext(text), true, &[]),
        node("InternalName", &wtext(&name), true, &[]),
        node("OriginalFilename", &wtext(&name), true, &[]),
        node("ProductName", &wtext("rs2"), true, &[]),
        node("ProductVersion", &wtext(text), true, &[]),
    ];
    let table = node("040904B0", &[], true, &strings);
    let sfi = node("StringFileInfo", &[], true, &[table]);
    let tr = node("Translation", &[0x09, 0x04, 0xb0, 0x04], false, &[]);
    let vfi = node("VarFileInfo", &[], true, &[tr]);
    node("VS_VERSION_INFO", &fixed, false, &[sfi, vfi])
}

/// The version resource of a file (a path, or a name found as
/// LoadLibrary would).
fn version_of(name: &[u8]) -> Option<Vec<u8>> {
    // (A system DLL by its path in Windows' directory is rs2's file.)
    let system = |f: &[u8]| crate::process::system_dll(f).map(|_| made_version(&crate::process::base_name(f), ".dll"));
    if let Some(v) = system(name) {
        return Some(v);
    }
    if name.contains(&b'\\') || name.contains(&b':') {
        if let Some(mut f) = File::open(name) {
            return pe_version(&mut f);
        }
    }
    let mut buf = [0u8; 300];
    let n = unsafe { crate::file::SearchPathA(core::ptr::null(), crate::z(name).as_ptr(), b".dll\0".as_ptr(), 300, buf.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    if n > 0 && n < buf.len() {
        // (One of rs2's own has none: made below.)
        if let Some(v) = File::open(&buf[..n]).and_then(|mut f| pe_version(&mut f)) {
            return Some(v);
        }
    }
    let base = crate::process::base_name(name);
    // Windows's own programs asked for in its system directory (Office
    // 2000's setup reads msiexec.exe's): rs2's stand-in on the PATH.
    if crate::process::system_program(name).is_some() {
        return Some(made_version(&base, ".exe"));
    }
    (crate::process::win32_module(&base).is_some() || crate::process::stub_dll(&base).is_some()).then(|| made_version(&base, ".dll"))
}

fn size_of(name: &[u8], handle: *mut u32) -> u32 {
    if !handle.is_null() {
        unsafe { *handle = 0 };
    }
    match version_of(name) {
        Some(v) => v.len() as u32 * 2 + 16,
        None => fail(err::RESOURCE_TYPE_NOT_FOUND, 0),
    }
}

fn info(name: &[u8], len: u32, data: *mut u8) -> i32 {
    let Some(v) = version_of(name) else { return fail(err::RESOURCE_TYPE_NOT_FOUND, FALSE) };
    if data.is_null() {
        return FALSE;
    }
    let n = v.len().min(len as usize);
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), data, n);
        // VerQueryValueA's ANSI strings go after the resource, from here.
        if len as usize >= v.len() + 8 {
            let o = (v.len() + 3) & !3;
            if o + 4 <= len as usize {
                (data.add(o) as *mut u32).write_unaligned((o + 4) as u32);
            }
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileVersionInfoSizeA(name: *const u8, handle: *mut u32) -> u32 {
    size_of(unsafe { cstr(name) }, handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32 {
    size_of(&from_wide(unsafe { wstr(name) }), handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileVersionInfoA(name: *const u8, _h: u32, len: u32, data: *mut u8) -> i32 {
    info(unsafe { cstr(name) }, len, data)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileVersionInfoW(name: *const u16, _h: u32, len: u32, data: *mut u8) -> i32 {
    info(&from_wide(unsafe { wstr(name) }), len, data)
}

/// The node at `path` ("\StringFileInfo\040904B0\FileVersion") of the
/// version resource at `block`: (offset of its value, its wValueLength,
/// whether it is text).
fn find(block: *const u8, path: &[u16]) -> Option<(usize, usize, bool)> {
    let rd = |o: usize| unsafe { (block.add(o) as *const u16).read_unaligned() } as usize;
    let parse = |o: usize| -> (usize, usize, bool, Vec<u16>, usize) {
        let (len, vlen, ty) = (rd(o), rd(o + 2), rd(o + 4) == 1);
        let mut k = Vec::new();
        let mut p = o + 6;
        while rd(p) != 0 {
            k.push(rd(p) as u16);
            p += 2;
        }
        p = (p + 2 + 3) & !3;
        (len, vlen, ty, k, p)
    };
    let mut o = 0;
    let parts = path.split(|&c| c == b'\\' as u16).filter(|p| !p.is_empty());
    for part in parts {
        let (len, vlen, ty, _, v) = parse(o);
        let mut c = (v + if ty { vlen * 2 } else { vlen } + 3) & !3;
        let end = o + len;
        let mut found = None;
        while c + 6 <= end {
            let (cl, _, _, key, _) = parse(c);
            if cl == 0 {
                break;
            }
            if key.len() == part.len() && key.iter().zip(part).all(|(a, b)| crate::text::wupper(*a) == crate::text::wupper(*b)) {
                found = Some(c);
                break;
            }
            c = (c + cl + 3) & !3;
        }
        o = found?;
    }
    let (_, vlen, ty, _, v) = parse(o);
    Some((v, vlen, ty))
}

/// A string (CompanyName, InternalName...) of the version resource of
/// this process's program, in its first language.
pub fn program_string(name: &str) -> Option<Vec<u8>> {
    use crate::res::{self, Name};
    let ty = Name::Id(RT_VERSION as u16);
    let n = res::names(0, &ty).into_iter().next()?;
    let (p, size) = res::data(0, res::find(0, &ty, &n, None)?)?;
    let b = p as *const u8;
    // VS_VERSIONINFO: its length, within the resource.
    if size < 6 || unsafe { (b as *const u16).read_unaligned() } as u32 > size {
        return None;
    }
    // The first language's table: the first child of StringFileInfo, whose
    // key follows the 6-byte header.
    let (tables, _, _) = find(b, &to_wide(b"\\StringFileInfo"))?;
    let lang = unsafe { wstr(b.add(tables + 6) as *const u16) };
    let mut path = to_wide(b"\\StringFileInfo\\");
    path.extend_from_slice(lang);
    path.push(b'\\' as u16);
    path.extend(name.encode_utf16());
    let (v, len, _) = find(b, &path)?;
    (len != 0).then(|| from_wide(unsafe { wstr(b.add(v) as *const u16) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerQueryValueW(block: *const u8, sub: *const u16, out: *mut usize, len: *mut u32) -> i32 {
    if block.is_null() || sub.is_null() {
        return FALSE;
    }
    let Some((v, vlen, _)) = find(block, unsafe { wstr(sub) }) else { return FALSE };
    unsafe {
        if !out.is_null() {
            *out = block.add(v) as usize;
        }
        if !len.is_null() {
            *len = vlen as u32;
        }
    }
    (vlen != 0) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerQueryValueA(block: *const u8, sub: *const u8, out: *mut usize, len: *mut u32) -> i32 {
    if block.is_null() || sub.is_null() {
        return FALSE;
    }
    let Some((v, vlen, text)) = find(block, &to_wide(unsafe { cstr(sub) })) else { return FALSE };
    let mut p = unsafe { block.add(v) } as usize;
    if text && vlen > 0 {
        // An ANSI copy after the resource (see `info`).
        let total = unsafe { (block as *const u16).read_unaligned() } as usize;
        let at = (total + 3) & !3;
        let cursor = unsafe { (block.add(at) as *const u32).read_unaligned() } as usize;
        let w: Vec<u16> = (0..vlen).map(|i| unsafe { (block.add(v + 2 * i) as *const u16).read_unaligned() }).take_while(|&c| c != 0).collect();
        let a = from_wide(&w);
        if cursor >= at + 4 && cursor + a.len() + 1 <= 2 * total + 16 {
            unsafe {
                let d = block.add(cursor) as *mut u8;
                core::ptr::copy_nonoverlapping(a.as_ptr(), d, a.len());
                *d.add(a.len()) = 0;
                (block.add(at) as *mut u32).write_unaligned((cursor + a.len() + 1) as u32);
            }
            p = (unsafe { block.add(cursor) } as u32) as usize;
        }
    }
    unsafe {
        if !out.is_null() {
            *out = p;
        }
        if !len.is_null() {
            *len = vlen as u32;
        }
    }
    (vlen != 0) as i32
}

// ---- VerFindFile and VerInstallFile ----
//
// Setup programs ask VerFindFile where a file belongs (a shared one in
// the system directory, else the program's) and where a copy is now, then
// VerInstallFile copies (and expands: LZ32) it there.

const VFFF_ISSHAREDFILE: u32 = 1;
const VFF_CURNEDEST: u32 = 1;
const VFF_BUFFTOOSMALL: u32 = 4;
const VIFF_FORCEINSTALL: u32 = 1;
const VIF_TEMPFILE: u32 = 0x1;
const VIF_SRCOLD: u32 = 0x4;
const VIF_CANNOTCREATE: u32 = 0x800;
const VIF_CANNOTREADSRC: u32 = 0x1_0000;
const VIF_CANNOTREADDST: u32 = 0x2_0000;
const VIF_OUTOFMEMORY: u32 = 0x8_0000;
const VIF_BUFFTOOSMALL: u32 = 0x4_0000;

fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut p = dir.to_vec();
    if !p.is_empty() && !matches!(p.last(), Some(b'\\') | Some(b'/') | Some(b':')) {
        p.push(b'\\');
    }
    p.extend_from_slice(name);
    p
}

fn exists(path: &[u8]) -> bool {
    let p = crate::z(path);
    let a = unsafe { crate::file::GetFileAttributesA(p.as_ptr()) };
    a != u32::MAX
}

/// Copy `s` into a caller's buffer of `*len` bytes; whether it fit. The
/// length is set to what is needed either way.
unsafe fn give(s: &[u8], buf: *mut u8, len: *mut u32) -> bool {
    let room = unsafe { *len } as usize;
    unsafe { *len = s.len() as u32 + 1 };
    if buf.is_null() || room == 0 {
        return false;
    }
    let k = s.len().min(room - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, k);
        *buf.add(k) = 0;
    }
    k == s.len()
}

fn system_dir() -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { crate::misc::GetSystemDirectoryA(b.as_mut_ptr(), 260) } as usize;
    b[..n.min(259)].to_vec()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerFindFileA(flags: u32, name: *const u8, _win_dir: *const u8, app_dir: *const u8, cur: *mut u8, cur_len: *mut u32, dest: *mut u8, dest_len: *mut u32) -> u32 {
    let name = unsafe { cstr(name) };
    let app = if app_dir.is_null() { &b""[..] } else { unsafe { cstr(app_dir) } };
    let sys = system_dir();
    let d: Vec<u8> = if flags & VFFF_ISSHAREDFILE != 0 || app.is_empty() { sys.clone() } else { app.to_vec() };
    // Where a copy is now: the destination, the system directory, the
    // program's directory.
    let c: Vec<u8> = [d.clone(), sys, app.to_vec()].into_iter().find(|x| !x.is_empty() && exists(&join(x, name))).unwrap_or_default();
    let mut r = 0;
    if !c.is_empty() && !c.eq_ignore_ascii_case(&d) {
        r |= VFF_CURNEDEST;
    }
    let ok1 = unsafe { give(&c, cur, cur_len) } || c.is_empty() && !cur.is_null();
    let ok2 = unsafe { give(&d, dest, dest_len) };
    if !ok1 || !ok2 {
        r |= VFF_BUFFTOOSMALL;
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerFindFileW(flags: u32, name: *const u16, win_dir: *const u16, app_dir: *const u16, cur: *mut u16, cur_len: *mut u32, dest: *mut u16, dest_len: *mut u32) -> u32 {
    let a = |p: *const u16| if p.is_null() { Vec::new() } else { crate::z(&from_wide(unsafe { wstr(p) })) };
    let (n, w, ap) = (a(name), a(win_dir), a(app_dir));
    let (mut cb, mut db) = ([0u8; 260], [0u8; 260]);
    let (mut cl, mut dl) = (260u32, 260u32);
    let r = unsafe { VerFindFileA(flags, n.as_ptr(), if win_dir.is_null() { core::ptr::null() } else { w.as_ptr() }, if app_dir.is_null() { core::ptr::null() } else { ap.as_ptr() }, cb.as_mut_ptr(), &mut cl, db.as_mut_ptr(), &mut dl) };
    let mut r = r & !VFF_BUFFTOOSMALL;
    let mut out = |b: &[u8], buf: *mut u16, len: *mut u32| {
        let s = to_wide(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
        let room = unsafe { *len } as usize;
        unsafe { *len = s.len() as u32 + 1 };
        if buf.is_null() || room <= s.len() {
            r |= VFF_BUFFTOOSMALL;
            return;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
            *buf.add(s.len()) = 0;
        }
    };
    out(&cb, cur, cur_len);
    out(&db, dest, dest_len);
    r
}

/// VerInstallFile: copy (expanding) src_dir\src to dest_dir\dest; a
/// newer copy there is kept unless VIFF_FORCEINSTALL.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerInstallFileA(flags: u32, src: *const u8, dest: *const u8, src_dir: *const u8, dest_dir: *const u8, _cur_dir: *const u8, tmp: *mut u8, tmp_len: *mut u32) -> u32 {
    let (src, dest) = unsafe { (cstr(src), cstr(dest)) };
    let (sd, dd) = unsafe { (cstr(src_dir), cstr(dest_dir)) };
    let Some(raw) = read_file(&join(sd, src)) else { return VIF_CANNOTREADSRC };
    let data = szdd::expand(&raw).unwrap_or(raw);
    let to = join(dd, dest);
    if flags & VIFF_FORCEINSTALL == 0 && exists(&to) {
        let old = read_file(&to).map(|d| file_version(&d)).unwrap_or(None);
        let new = file_version(&data);
        if let (Some(o), Some(n)) = (old, new) {
            if n < o {
                if !tmp_len.is_null() {
                    unsafe { give(b"", tmp, tmp_len) };
                }
                return VIF_SRCOLD;
            }
        } else if read_file(&to).is_none() {
            return VIF_CANNOTREADDST;
        }
    }
    let zp = crate::z(&to);
    let h = unsafe { crate::file::CreateFileA(zp.as_ptr(), 0x4000_0000, 0, core::ptr::null(), 2, 0x80, 0) };
    if h as u32 == u32::MAX {
        return VIF_CANNOTCREATE;
    }
    let mut put = 0u32;
    let ok = unsafe { crate::file::WriteFile(h as u32, data.as_ptr(), data.len() as u32, &mut put, 0) } != 0 && put as usize == data.len();
    crate::handles::CloseHandle(h as u32);
    if !ok {
        return VIF_OUTOFMEMORY;
    }
    if !tmp_len.is_null() && !unsafe { give(b"", tmp, tmp_len) } && !tmp.is_null() {
        return VIF_BUFFTOOSMALL;
    }
    let _ = VIF_TEMPFILE;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerInstallFileW(flags: u32, src: *const u16, dest: *const u16, src_dir: *const u16, dest_dir: *const u16, cur_dir: *const u16, tmp: *mut u16, tmp_len: *mut u32) -> u32 {
    let a = |p: *const u16| if p.is_null() { crate::z(b"") } else { crate::z(&from_wide(unsafe { wstr(p) })) };
    let mut t = [0u8; 260];
    let mut tl = 260u32;
    let r = unsafe { VerInstallFileA(flags, a(src).as_ptr(), a(dest).as_ptr(), a(src_dir).as_ptr(), a(dest_dir).as_ptr(), a(cur_dir).as_ptr(), t.as_mut_ptr(), &mut tl) };
    if !tmp_len.is_null() {
        let room = unsafe { *tmp_len };
        unsafe { *tmp_len = 1 };
        if !tmp.is_null() && room > 0 {
            unsafe { *tmp = 0 };
        }
    }
    r
}

/// A PE file's fixed file version (dwFileVersionMS, LS), if it has one.
fn file_version(data: &[u8]) -> Option<(u32, u32)> {
    // VS_FIXEDFILEINFO starts with its signature 0xFEEF04BD.
    let sig = 0xfeef_04bdu32.to_le_bytes();
    let i = data.windows(4).position(|w| w == sig)?;
    let r = |o: usize| data.get(i + o..i + o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    Some((r(8)?, r(12)?))
}

/// VerLanguageName: a LANGID in words.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerLanguageNameA(lang: u32, buf: *mut u8, n: u32) -> u32 {
    const NAMES: &[(u32, &[u8])] = &[
        (0x0000, b"Language Neutral"),
        (0x0400, b"Process Default Language"),
        (0x0401, b"Arabic (Saudi Arabia)"),
        (0x0404, b"Chinese (Taiwan)"),
        (0x0405, b"Czech (Czech Republic)"),
        (0x0406, b"Danish (Denmark)"),
        (0x0407, b"German (Germany)"),
        (0x0408, b"Greek (Greece)"),
        (0x0409, b"English (United States)"),
        (0x040a, b"Spanish (Spain, Traditional Sort)"),
        (0x040b, b"Finnish (Finland)"),
        (0x040c, b"French (France)"),
        (0x040d, b"Hebrew (Israel)"),
        (0x040e, b"Hungarian (Hungary)"),
        (0x0410, b"Italian (Italy)"),
        (0x0411, b"Japanese (Japan)"),
        (0x0412, b"Korean (Korea)"),
        (0x0413, b"Dutch (Netherlands)"),
        (0x0414, b"Norwegian (Bokmal) (Norway)"),
        (0x0415, b"Polish (Poland)"),
        (0x0416, b"Portuguese (Brazil)"),
        (0x0419, b"Russian (Russia)"),
        (0x041d, b"Swedish (Sweden)"),
        (0x041f, b"Turkish (Turkey)"),
        (0x0804, b"Chinese (PRC)"),
        (0x0807, b"German (Switzerland)"),
        (0x0809, b"English (United Kingdom)"),
        (0x080c, b"French (Belgium)"),
        (0x0816, b"Portuguese (Portugal)"),
        (0x0c04, b"Chinese (Hong Kong S.A.R.)"),
        (0x0c09, b"English (Australia)"),
        (0x0c0a, b"Spanish (Spain, International Sort)"),
        (0x0c0c, b"French (Canada)"),
        (0x1009, b"English (Canada)"),
        (0x1409, b"English (New Zealand)"),
    ];
    let t = NAMES.iter().find(|x| x.0 == lang & 0xffff).map_or(&b"Language Neutral"[..], |x| x.1);
    if !buf.is_null() && n != 0 {
        let k = t.len().min(n as usize - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(t.as_ptr(), buf, k);
            *buf.add(k) = 0;
        }
    }
    t.len() as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerLanguageNameW(lang: u32, buf: *mut u16, n: u32) -> u32 {
    let mut b = [0u8; 64];
    let len = unsafe { VerLanguageNameA(lang, b.as_mut_ptr(), 64) };
    if !buf.is_null() && n != 0 {
        let k = len.min(n - 1) as usize;
        unsafe {
            (0..k).for_each(|i| *buf.add(i) = b[i] as u16);
            *buf.add(k) = 0;
        }
    }
    len
}
