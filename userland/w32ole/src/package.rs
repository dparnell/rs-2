//! Objects made from files (OleCreateFromFile): a file whose class has a
//! server is loaded there and gives its data for the container's storage;
//! any other becomes a Package, which OLE's packager made on Windows: the
//! file itself (the "\1Ole10Native" stream) and a picture of an icon over
//! its name. Opening a package opens a copy of the file in TEMP.

use alloc::vec::Vec;

use crate::com::Guid;
use crate::ole2::{Format, Medium};
use crate::handler::{name, read_stream, write_stream, Pres, CLSID_PACKAGE, CF_METAFILEPICT};
use crate::{call_method, release, wstr, E_INVALIDARG, S_OK};

const IID_IPERSISTFILE: Guid = Guid::ole(0x0000_010b);
const IID_IPERSISTSTORAGE: Guid = Guid::ole(0x0000_010a);
const IID_IOLEOBJECT: Guid = Guid::ole(0x0000_0112);
const IID_IDATAOBJECT: Guid = Guid::ole(0x0000_010e);
const E_FAIL: u32 = 0x8000_4005;
const E_ABORT: u32 = 0x8000_4004;
const MK_E_CANTOPENFILE: u32 = 0x8004_01ea;
const TYMED_MFPICT: u32 = 32;
const TYMED_ISTORAGE: u32 = 8;
const IDI_APPLICATION: u32 = 32512;

unsafe extern "stdcall" {
    #[link_name = "W32USER.CreateCompatibleDC"]
    fn CreateCompatibleDC(dc: u32) -> u32;
    #[link_name = "W32USER.DeleteDC"]
    fn DeleteDC(dc: u32) -> i32;
    #[link_name = "W32USER.GetDC"]
    fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    fn ReleaseDC(h: u32, dc: u32) -> i32;
    #[link_name = "W32USER.CreateCompatibleBitmap"]
    fn CreateCompatibleBitmap(dc: u32, w: i32, h: i32) -> u32;
    #[link_name = "W32USER.SelectObject"]
    fn SelectObject(dc: u32, h: u32) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    fn DeleteObject(h: u32) -> i32;
    #[link_name = "W32USER.PatBlt"]
    fn PatBlt(dc: u32, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    #[link_name = "W32USER.DrawIcon"]
    fn DrawIcon(dc: u32, x: i32, y: i32, icon: u32) -> i32;
    #[link_name = "W32USER.LoadIconA"]
    fn LoadIconA(inst: usize, name: usize) -> u32;
    #[link_name = "W32USER.GetDIBits"]
    fn GetDIBits(dc: u32, bm: u32, first: u32, n: u32, bits: *mut u8, bmi: *mut u8, usage: u32) -> i32;
    #[link_name = "W32USER.StretchDIBits"]
    fn StretchDIBits(dc: u32, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32;
    #[link_name = "W32USER.CreateFontA"]
    fn CreateFontA(h: i32, w: i32, esc: i32, or: i32, weight: i32, it: u32, un: u32, so: u32, cs: u32, out: u32, clip: u32, q: u32, pf: u32, face: *const u8) -> u32;
    #[link_name = "W32USER.GetTextExtentPoint32W"]
    fn GetTextExtentPoint32W(dc: u32, s: *const u16, n: i32, size: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.TextOutW"]
    fn TextOutW(dc: u32, x: i32, y: i32, s: *const u16, n: i32) -> i32;
    #[link_name = "W32USER.SetBkMode"]
    fn SetBkMode(dc: u32, mode: i32) -> i32;
    #[link_name = "W32USER.SetMapMode"]
    fn SetMapMode(dc: u32, mode: i32) -> i32;
    #[link_name = "W32USER.SetWindowOrgEx"]
    fn SetWindowOrgEx(dc: u32, x: i32, y: i32, old: usize) -> i32;
    #[link_name = "W32USER.SetWindowExtEx"]
    fn SetWindowExtEx(dc: u32, x: i32, y: i32, old: usize) -> i32;
    #[link_name = "W32USER.CreateMetaFileA"]
    fn CreateMetaFileA(name: usize) -> u32;
    #[link_name = "W32USER.CloseMetaFile"]
    fn CloseMetaFile(dc: u32) -> u32;
    #[link_name = "W32USER.RegisterClipboardFormatA"]
    fn RegisterClipboardFormatA(name: *const u8) -> u32;
    #[link_name = "W32USER.MessageBoxW"]
    fn MessageBoxW(h: u32, text: *const u16, title: *const u16, fl: u32) -> i32;
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.GetTempPathW"]
    fn GetTempPathW(n: u32, p: *mut u16) -> u32;
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, fl: u32, t: u32) -> u32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, p: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(cp: u32, fl: u32, s: *const u16, n: i32, d: *mut u8, dn: i32, def: usize, used: usize) -> i32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(cp: u32, fl: u32, s: *const u8, n: i32, d: *mut u16, dn: i32) -> i32;
}

fn z(s: &[u16]) -> Vec<u16> {
    s.iter().copied().chain([0]).collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn ansi(s: &[u16]) -> Vec<u8> {
    let mut b = alloc::vec![0u8; s.len() * 2];
    let n = unsafe { WideCharToMultiByte(0, 0, s.as_ptr(), s.len() as i32, b.as_mut_ptr(), b.len() as i32, 0, 0) };
    b.truncate(n.max(0) as usize);
    b
}

pub fn unansi(s: &[u8]) -> Vec<u16> {
    let mut b = alloc::vec![0u16; s.len()];
    let n = unsafe { MultiByteToWideChar(0, 0, s.as_ptr(), s.len() as i32, b.as_mut_ptr(), b.len() as i32) };
    b.truncate(n.max(0) as usize);
    b
}

/// A path's last part.
fn base(p: &[u16]) -> &[u16] {
    let at = p.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16).map_or(0, |i| i + 1);
    &p[at..]
}

// ---- Icons with names ----

/// A METAFILEPICT of an icon over its name.
fn icon_picture(icon: u32, label: &[u16]) -> usize {
    const SIZE: i32 = 32;
    unsafe {
        let screen = GetDC(0);
        let dc = CreateCompatibleDC(screen);
        // The icon on white, as a DIB (a metafile holds no icon).
        let bm = CreateCompatibleBitmap(screen, SIZE, SIZE);
        let old = SelectObject(dc, bm);
        PatBlt(dc, 0, 0, SIZE, SIZE, 0x00ff_0062); // WHITENESS
        DrawIcon(dc, 0, 0, icon);
        SelectObject(dc, old);
        let mut bmi = alloc::vec![0u8; 40];
        for (o, v) in [(0, 40u32), (4, SIZE as u32), (8, SIZE as u32), (12, 1 | 24 << 16)] {
            bmi[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut bits = alloc::vec![0u8; (SIZE * SIZE * 3) as usize];
        GetDIBits(dc, bm, 0, SIZE as u32, bits.as_mut_ptr(), bmi.as_mut_ptr(), 0);
        DeleteObject(bm);

        let font = CreateFontA(-11, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, c"MS Sans Serif".as_ptr() as *const u8);
        let mut size = [0i32; 2];
        let old = SelectObject(dc, font);
        if !label.is_empty() {
            GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32, &mut size);
        }
        SelectObject(dc, old);
        DeleteDC(dc);
        ReleaseDC(0, screen);

        let w = (size[0] + 8).max(SIZE + 8);
        let h = SIZE + 4 + size[1];
        let mdc = CreateMetaFileA(0);
        if mdc == 0 {
            DeleteObject(font);
            return 0;
        }
        SetMapMode(mdc, 8);
        SetWindowOrgEx(mdc, 0, 0, 0);
        SetWindowExtEx(mdc, w, h, 0);
        StretchDIBits(mdc, (w - SIZE) / 2, 0, SIZE, SIZE, 0, 0, SIZE, SIZE, bits.as_ptr(), bmi.as_ptr(), 0, 0x00cc_0020);
        if !label.is_empty() {
            let old = SelectObject(mdc, font);
            SetBkMode(mdc, 1);
            TextOutW(mdc, (w - size[0]) / 2, SIZE + 4, label.as_ptr(), label.len() as i32);
            SelectObject(mdc, old);
        }
        let mf = CloseMetaFile(mdc);
        DeleteObject(font);
        if mf == 0 {
            return 0;
        }
        let himetric = |v: i32| (v * 2540 / 96) as u32;
        let mut b: Vec<u8> = [8, himetric(w), himetric(h)].iter().flat_map(|v| v.to_le_bytes()).collect();
        b.resize(crate::at(12, 16), 0);
        b.extend_from_slice(&crate::handle(mf).to_le_bytes());
        crate::dataobj::new_block(&b, 0x2002)
    }
}

/// OleMetafilePictFromIconAndLabel(icon, label, source file, icon's index)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleMetafilePictFromIconAndLabel(icon: u32, label: *const u16, _file: usize, _index: u32) -> usize {
    if icon == 0 {
        return 0;
    }
    let l = if label.is_null() { Vec::new() } else { unsafe { wstr(label) }.to_vec() };
    icon_picture(icon, &l)
}

/// OleGetIconOfClass(clsid, label, use the type's name as the label)
/// (The programs' own icons aren't read: the standard one.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleGetIconOfClass(clsid: *const Guid, label: *const u16, by_type: i32) -> usize {
    if clsid.is_null() {
        return 0;
    }
    let mut l = if label.is_null() { Vec::new() } else { unsafe { wstr(label) }.to_vec() };
    if label.is_null() && by_type != 0 {
        let mut p = 0usize;
        // USERCLASSTYPE_SHORT
        if unsafe { crate::ole2::OleRegGetUserType(clsid, 2, &mut p) } == S_OK && p != 0 {
            l = unsafe { wstr(p as *const u16) }.to_vec();
            crate::com::CoTaskMemFree(p as *mut u8);
        }
    }
    icon_picture(unsafe { LoadIconA(0, IDI_APPLICATION as usize) }, &l)
}

/// OleGetIconOfFile(file, use its name as the label)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleGetIconOfFile(file: *const u16, named: i32) -> usize {
    if file.is_null() {
        return 0;
    }
    let p = unsafe { wstr(file) };
    icon_picture(unsafe { LoadIconA(0, IDI_APPLICATION as usize) }, if named != 0 { base(&p) } else { &[] })
}

// ---- Objects from files ----

/// OleCreateFromFile(CLSID_NULL, file, iid, renderopt, format, site,
/// storage, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateFromFile(_clsid: usize, file: *const u16, iid: *const Guid, render: u32, _fmt: usize, site: usize, stg: usize, o: *mut usize) -> u32 {
    if o.is_null() || file.is_null() || iid.is_null() || stg == 0 {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let path = unsafe { wstr(file) }.to_vec();
    let mut clsid = Guid::ole(0);
    let mut r = unsafe { crate::storage::GetClassFile(file, &mut clsid as *mut Guid as *mut u8) };
    if r == S_OK {
        r = unsafe { embed(&clsid, &path, render, stg) };
    }
    if crate::tracing() {
        crate::trace(format_args!("OleCreateFromFile {} render {render}: by its server {r:#x}", alloc::string::String::from_utf16_lossy(&path)));
    }
    if r != S_OK {
        r = package(&path, stg, false);
    }
    if r != S_OK {
        return r;
    }
    unsafe { crate::dataobj::OleLoad(stg, iid, site, o) }
}

/// The file loaded by its class's server, whose data goes to the storage.
unsafe fn embed(clsid: &Guid, path: &[u16], render: u32, stg: usize) -> u32 {
    unsafe {
        let mut pf = 0usize;
        // CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER
        let r = crate::com::CoCreateInstance(clsid, 0, 5, &IID_IPERSISTFILE, &mut pf);
        if r != S_OK {
            return r;
        }
        let ole = crate::query(pf, &IID_IOLEOBJECT);
        let data = crate::query(pf, &IID_IDATAOBJECT);
        // Load(file, STGM_READ | STGM_SHARE_DENY_NONE)
        let mut r = call_method(pf, 5, &[z(path).as_ptr() as usize, 0x40]);
        if r & 0x8000_0000 == 0 {
            crate::storage::WriteClassStg(stg, clsid as *const Guid as *const u8);
            let f = Format::new(RegisterClipboardFormatA(c"Embed Source".as_ptr() as *const u8), 1, TYMED_ISTORAGE);
            let mut m = Medium { tymed: TYMED_ISTORAGE, h: stg, unk: 0 };
            // IDataObject::GetDataHere; a server without it may save.
            r = if data != 0 { call_method(data, 4, &[f.ptr(), m.ptr()]) } else { E_FAIL };
            if crate::tracing() {
                crate::trace(format_args!("GetDataHere(Embed Source): {r:#x}"));
            }
            if r != S_OK {
                let ps = crate::query(pf, &IID_IPERSISTSTORAGE);
                if ps != 0 {
                    r = crate::storage::OleSave(ps, stg, 0);
                    call_method(ps, 8, &[0]); // SaveCompleted
                    release(ps);
                }
            }
            if r == S_OK && render != 0 && data != 0 {
                let f = Format::new(CF_METAFILEPICT, 1, TYMED_MFPICT);
                let mut m = Medium::NONE;
                if call_method(data, 3, &[f.ptr(), m.ptr()]) == S_OK {
                    keep(stg, m.h);
                    crate::ole2::ReleaseStgMedium(&mut m);
                }
            }
            if r == S_OK {
                call_method(stg, 9, &[0]); // Commit
            }
        }
        if ole != 0 {
            call_method(ole, 6, &[1]); // Close(OLECLOSE_NOSAVE)
        }
        for p in [data, ole, pf] {
            if p != 0 {
                release(p);
            }
        }
        r
    }
}

/// A METAFILEPICT as a storage's cached picture.
fn keep(stg: usize, h: usize) -> bool {
    Pres::of_handle(CF_METAFILEPICT, 1, h).is_some_and(|p| write_stream(stg, &crate::handler::pres_name(0), &p.bytes()) == S_OK)
}

/// The file as a package (`link`: only its path).
pub fn package(path: &[u16], stg: usize, link: bool) -> u32 {
    let Ok(data) = crate::storage::read_file(path) else { return MK_E_CANTOPENFILE };
    let data = if link { Vec::new() } else { data };
    let (label, full) = (ansi(base(path)), ansi(path));
    let mut v = alloc::vec![2u8, 0];
    for s in [&label, &full] {
        v.extend_from_slice(s);
        v.push(0);
    }
    v.extend_from_slice(&[0, 0, if link { 1 } else { 3 }, 0]); // a link, an embedded file
    v.extend_from_slice(&(full.len() as u32 + 1).to_le_bytes());
    v.extend_from_slice(&full);
    v.push(0);
    v.extend_from_slice(&(data.len() as u32).to_le_bytes());
    v.extend_from_slice(&data);
    let mut s = (v.len() as u32).to_le_bytes().to_vec();
    s.append(&mut v);
    unsafe {
        crate::storage::WriteClassStg(stg, &CLSID_PACKAGE as *const Guid as *const u8);
        crate::storage::WriteFmtUserTypeStg(stg, RegisterClipboardFormatA(c"Package".as_ptr() as *const u8), wide("Package").as_ptr());
    }
    let r = write_stream(stg, &name(1, "Ole10Native"), &s);
    if r != S_OK {
        return r;
    }
    let h = icon_picture(unsafe { LoadIconA(0, IDI_APPLICATION as usize) }, base(path));
    if h != 0 {
        keep(stg, h);
        unsafe { crate::ole2::ReleaseStgMedium(&mut Medium { tymed: TYMED_MFPICT, h, unk: 0 }) };
    }
    unsafe { call_method(stg, 9, &[0]) }
}

/// A package's file name and contents, or a linked file's path.
fn unpack(b: &[u8]) -> Option<(Vec<u16>, Option<&[u8]>)> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?) as usize);
    let text = |o: &mut usize| {
        let s = b.get(*o..)?;
        let n = s.iter().position(|&c| c == 0)?;
        *o += n + 1;
        Some(&s[..n])
    };
    let mut o = 6;
    let label = text(&mut o)?;
    let full = text(&mut o)?;
    // (2 bytes, then 3: an embedded file; 1 is a link to one.)
    match b.get(o + 2..o + 4)? {
        [1, 0] => return Some((unansi(full), None)),
        [3, 0] => {}
        _ => return None,
    }
    o += 4;
    o = o.checked_add(4)?.checked_add(u32_at(o)?)?;
    let n = u32_at(o)?;
    let data = b.get(o + 4..(o + 4).checked_add(n)?)?;
    let n = unansi(full);
    let n = if base(&n).is_empty() { unansi(label) } else { n };
    let n = base(&n).to_vec();
    (!n.is_empty()).then_some((n, Some(data)))
}

/// Open a package: a copy of its file, in TEMP, in the file's program.
/// What is changed there does not come back.
pub fn open(stg: usize, parent: u32) -> u32 {
    let Some(b) = read_stream(stg, &name(1, "Ole10Native")) else { return E_FAIL };
    let Some((file, data)) = unpack(&b) else { return E_FAIL };
    let dot = file.iter().rposition(|&c| c == b'.' as u16).unwrap_or(file.len());
    let ext: Vec<u8> = file[dot..].iter().map(|&c| (c as u8).to_ascii_uppercase()).collect();
    // A document from elsewhere must not start a program unasked.
    if matches!(&ext[..], b".EXE" | b".COM" | b".BAT" | b".CMD" | b".PIF" | b".SCR" | b".VBS" | b".JS" | b".LNK" | b".REG" | b".MSI" | b".CPL") {
        let mut t = file.clone();
        t.extend(" is a program inside this document. Programs can do harm: run it only if you trust where the document came from.\n\nRun it?".encode_utf16());
        t.push(0);
        // MB_YESNO | MB_ICONEXCLAMATION | MB_DEFBUTTON2; IDYES
        if unsafe { MessageBoxW(parent, t.as_ptr(), wide("Package").as_ptr(), 0x134) } != 6 {
            return E_ABORT;
        }
    }
    let Some(data) = data else { return shell(&z(&file), parent) };
    let mut dir = alloc::vec![0u16; 300];
    let n = unsafe { GetTempPathW(300, dir.as_mut_ptr()) } as usize;
    if n == 0 || n > 290 {
        return E_FAIL;
    }
    dir.truncate(n);
    // A name of its own: CREATE_NEW never replaces a file.
    for k in 1..100 {
        let mut p = dir.clone();
        p.extend_from_slice(&file[..dot]);
        if k > 1 {
            p.extend(alloc::format!(" ({k})").encode_utf16());
        }
        p.extend_from_slice(&file[dot..]);
        p.push(0);
        unsafe {
            let h = CreateFileW(p.as_ptr(), 0x4000_0000, 0, 0, 1, 0x80, 0);
            if h == u32::MAX {
                continue;
            }
            let mut done = 0;
            let ok = WriteFile(h, data.as_ptr(), data.len() as u32, &mut done, 0) != 0 && done as usize == data.len();
            CloseHandle(h);
            if !ok {
                return E_FAIL;
            }
            return shell(&p, parent);
        }
    }
    E_FAIL
}

/// A file (with its NUL) in its program.
fn shell(p: &[u16], parent: u32) -> u32 {
    unsafe {
        let m = LoadLibraryA(c"SHELL32.DLL".as_ptr() as *const u8);
        let f = GetProcAddress(m, c"ShellExecuteW".as_ptr() as *const u8);
        if f == 0 {
            return E_FAIL;
        }
        let r = crate::invoke::call_stdcall(f, &[crate::handle(parent), 0, p.as_ptr() as usize, 0, 0, 1]).0;
        if crate::tracing() {
            crate::trace(format_args!("package: opened {}: {r}", alloc::string::String::from_utf16_lossy(&p[..p.len() - 1])));
        }
        if r > 32 { S_OK } else { E_FAIL }
    }
}
