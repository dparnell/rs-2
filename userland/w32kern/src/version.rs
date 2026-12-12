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

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The RT_VERSION resource of a PE file's bytes.
fn pe_version(f: &[u8]) -> Option<Vec<u8>> {
    let pe = u32_at(f, 0x3c)? as usize;
    if f.get(pe..pe + 4)? != b"PE\0\0" {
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
    let off = |rva: u32| -> Option<usize> {
        (0..nsec).find_map(|i| {
            let s = secs + 40 * i;
            let (vs, va, raw, ptr) = (u32_at(f, s + 8)?, u32_at(f, s + 12)?, u32_at(f, s + 16)?, u32_at(f, s + 20)?);
            (rva >= va && rva < va + vs.max(raw)).then(|| (ptr + rva - va) as usize)
        })
    };
    let root = off(rsrc)?;
    // The first entry with id `want` (or the first of any) of a directory.
    let entry = |dir: usize, want: Option<u32>| -> Option<u32> {
        let n = u16_at(f, dir + 12)? as usize + u16_at(f, dir + 14)? as usize;
        (0..n).map(|i| dir + 16 + 8 * i).find_map(|e| {
            let id = u32_at(f, e)?;
            (want.is_none() || want == Some(id)).then(|| u32_at(f, e + 4)).flatten()
        })
    };
    let t = entry(root, Some(RT_VERSION))?;
    let n = entry(root + (t & 0x7fff_ffff) as usize, None)?;
    let l = entry(root + (n & 0x7fff_ffff) as usize, None)?;
    let de = root + (l & 0x7fff_ffff) as usize;
    let (rva, size) = (u32_at(f, de)?, u32_at(f, de + 4)? as usize);
    let o = off(rva)?;
    Some(f.get(o..o + size)?.to_vec())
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

/// The version resource of a Windows DLL rs2 stands in for.
fn made_version(base: &[u8], ext: &str) -> Vec<u8> {
    let (ms, ls, text) = match base {
        b"COMCTL32" => (5 << 16 | 81, 4704 << 16 | 1100, "5.81.4704.1100"),
        // Windows Installer 3.1, as W32MSI's DllGetVersion says.
        b"MSI" | b"MSIEXEC" => (3 << 16 | 1, 4000 << 16, "3.1.4000.0"),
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
    if name.contains(&b'\\') || name.contains(&b':') {
        if let Some(f) = read_file(name) {
            return pe_version(&f);
        }
    }
    let mut buf = [0u8; 300];
    let n = unsafe { crate::file::SearchPathA(core::ptr::null(), crate::z(name).as_ptr(), b".dll\0".as_ptr(), 300, buf.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    if n > 0 && n < buf.len() {
        if let Some(f) = read_file(&buf[..n]) {
            return pe_version(&f);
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

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerQueryValueW(block: *const u8, sub: *const u16, out: *mut u32, len: *mut u32) -> i32 {
    if block.is_null() || sub.is_null() {
        return FALSE;
    }
    let Some((v, vlen, _)) = find(block, unsafe { wstr(sub) }) else { return FALSE };
    unsafe {
        if !out.is_null() {
            *out = block.add(v) as u32;
        }
        if !len.is_null() {
            *len = vlen as u32;
        }
    }
    (vlen != 0) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerQueryValueA(block: *const u8, sub: *const u8, out: *mut u32, len: *mut u32) -> i32 {
    if block.is_null() || sub.is_null() {
        return FALSE;
    }
    let Some((v, vlen, text)) = find(block, &to_wide(unsafe { cstr(sub) })) else { return FALSE };
    let mut p = unsafe { block.add(v) } as u32;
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
            p = unsafe { block.add(cursor) } as u32;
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
