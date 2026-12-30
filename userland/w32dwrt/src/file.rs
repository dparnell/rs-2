//! Font files: a reference is a loader and a key. Local files' loader is
//! this DLL's (the key: the file's time and its path), others are the
//! program's own.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::com::*;
use crate::{FILEACCESS, FILEFORMAT, FILENOTFOUND, INSUFFICIENT_BUFFER, vtbl};

pub struct File {
    /// None: a local file.
    loader: Option<Ref>,
    pub key: Vec<u8>,
}

impl File {
    pub fn is_local(&self) -> bool {
        self.loader.is_none()
    }
}

pub struct Stream {
    data: Box<[u8]>,
    time: u64,
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, flags: u32, template: usize) -> usize;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, o: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, high: *mut u32) -> u32;
    #[link_name = "W32KERN.GetFileTime"]
    fn GetFileTime(h: u32, c: usize, a: usize, w: *mut u64) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
}

/// The path in a local file's key.
fn path_of(key: &[u8]) -> Vec<u16> {
    key.get(8..).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

fn open(path: &[u16]) -> Option<(u32, u64)> {
    let h = unsafe { CreateFileW(path.as_ptr(), 0x8000_0000, 3, 0, 3, 0, 0) } as u32;
    if h == u32::MAX {
        return None;
    }
    let mut t = 0;
    unsafe { GetFileTime(h, 0, 0, &mut t) };
    Some((h, t))
}

fn read(key: &[u8]) -> Result<Stream, u32> {
    let path = path_of(key);
    if path.last() != Some(&0) {
        return Err(E_INVALIDARG);
    }
    let (h, time) = open(&path).ok_or(FILENOTFOUND)?;
    let n = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    let mut v = Vec::new();
    let mut got = 0;
    let ok = n != u32::MAX && v.try_reserve_exact(n as usize).is_ok() && {
        v.resize(n as usize, 0);
        unsafe { ReadFile(h, v.as_mut_ptr(), n, &mut got, 0) != 0 }
    };
    unsafe { CloseHandle(h) };
    if ok && got == n { Ok(Stream { data: v.into_boxed_slice(), time }) } else { Err(FILEACCESS) }
}

/// A reference to the file at `path` (no NUL).
pub fn local(path: &[u16]) -> usize {
    let mut p = path.to_vec();
    p.push(0);
    let time = open(&p).map_or(0, |(h, t)| {
        unsafe { CloseHandle(h) };
        t
    });
    let mut key = time.to_le_bytes().to_vec();
    key.extend(p.iter().flat_map(|c| c.to_le_bytes()));
    make(&vtbl::FILE, File { loader: None, key })
}

pub fn custom(loader: Ref, key: Vec<u8>) -> usize {
    make(&vtbl::FILE, File { loader: Some(loader), key })
}

/// What a file reference (anyone's) holds.
pub fn bytes(f: &Ref) -> Result<Box<[u8]>, u32> {
    if is_of(f.get(), &vtbl::FILE) {
        let x = unsafe { &*(f.get() as *const Obj<File>) };
        if x.v.loader.is_none() {
            return read(&x.v.key).map(|s| s.data);
        }
    }
    let (mut key, mut n, mut loader, mut stream) = (0usize, 0u32, 0usize, 0usize);
    let r = call(f.get(), 3, &[addr(&mut key), addr(&mut n)]);
    if failed(r) {
        return Err(r);
    }
    let r = call(f.get(), 4, &[addr(&mut loader)]);
    if failed(r) {
        return Err(r);
    }
    let loader = Ref::take(loader).ok_or(FILEFORMAT)?;
    let r = call(loader.get(), 3, &[key, n as usize, addr(&mut stream)]);
    if failed(r) {
        return Err(r);
    }
    let s = Ref::take(stream).ok_or(FILEFORMAT)?;
    // IDWriteFontFileStream: ReadFileFragment, ReleaseFileFragment, GetFileSize.
    let mut size = 0u64;
    let r = call(s.get(), 5, &[addr(&mut size)]);
    if failed(r) {
        return Err(r);
    }
    let (mut p, mut cx) = (0usize, 0usize);
    let f = |slot: usize| unsafe { *(*(s.get() as *const *const usize)).add(slot) };
    let frag: extern "stdcall" fn(usize, *mut usize, u64, u64, *mut usize) -> u32 = unsafe { core::mem::transmute(f(3)) };
    let r = frag(s.get(), &mut p, 0, size, &mut cx);
    if failed(r) || p == 0 {
        return Err(if failed(r) { r } else { FILEACCESS });
    }
    let data = unsafe { core::slice::from_raw_parts(p as *const u8, size as usize) }.into();
    let free: extern "stdcall" fn(usize, usize) = unsafe { core::mem::transmute(f(4)) };
    free(s.get(), cx);
    Ok(data)
}

// ---- IDWriteFontFile ----

pub(crate) unsafe extern "C" fn file_GetReferenceKey(this: &Obj<File>, key: *mut usize, n: *mut u32) -> u32 {
    put(key, this.v.key.as_ptr() as usize);
    put(n, this.v.key.len() as u32);
    S_OK
}

pub(crate) unsafe extern "C" fn file_GetLoader(this: &Obj<File>, o: *mut usize) -> u32 {
    out(o, Ok(match &this.v.loader {
        Some(l) => l.clone().give(),
        None => make(&vtbl::LOADER, ()),
    }))
}

pub(crate) unsafe extern "C" fn file_Analyze(this: usize, supported: *mut i32, kind: *mut u32, face: *mut u32, faces: *mut u32) -> u32 {
    let Some(f) = Ref::of(this) else { return E_INVALIDARG };
    let d = match bytes(&f) {
        Ok(d) => d,
        Err(e) => return e,
    };
    // DWRITE_FONT_FILE_TYPE, DWRITE_FONT_FACE_TYPE.
    let (ok, k, t) = match d.get(..4) {
        Some([0, 1, 0, 0] | b"true") => (crate::face::readable(&d), 2, 1),
        Some(b"OTTO") => (false, 1, 0),
        Some(b"ttcf") => (false, 3, 2),
        _ => (false, 0, 7),
    };
    put(supported, ok as i32);
    put(kind, k);
    put(face, t);
    put(faces, ok as u32);
    S_OK
}

// ---- IDWriteLocalFontFileLoader ----

unsafe fn key_at(key: *const u8, n: u32) -> &'static [u8] {
    if key.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(key, n as usize) } }
}

pub(crate) unsafe extern "C" fn loader_CreateStreamFromKey(_this: usize, key: *const u8, n: u32, o: *mut usize) -> u32 {
    out(o, read(unsafe { key_at(key, n) }).map(|s| make(&vtbl::STREAM, s)))
}

pub(crate) unsafe extern "C" fn loader_GetFilePathLengthFromKey(_this: usize, key: *const u8, n: u32, len: *mut u32) -> u32 {
    let p = path_of(unsafe { key_at(key, n) });
    if p.is_empty() {
        return E_INVALIDARG;
    }
    put(len, p.len() as u32 - 1);
    S_OK
}

pub(crate) unsafe extern "C" fn loader_GetFilePathFromKey(_this: usize, key: *const u8, n: u32, buf: *mut u16, size: u32) -> u32 {
    let p = path_of(unsafe { key_at(key, n) });
    if p.is_empty() || buf.is_null() {
        return E_INVALIDARG;
    }
    if (size as usize) < p.len() {
        return INSUFFICIENT_BUFFER;
    }
    unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), buf, p.len()) };
    S_OK
}

pub(crate) unsafe extern "C" fn loader_GetLastWriteTimeFromKey(_this: usize, key: *const u8, n: u32, t: *mut u64) -> u32 {
    let k = unsafe { key_at(key, n) };
    let Some(b) = k.first_chunk::<8>() else { return E_INVALIDARG };
    put(t, u64::from_le_bytes(*b));
    S_OK
}

// ---- IDWriteFontFileStream ----

pub(crate) unsafe extern "C" fn stream_ReadFileFragment(this: &Obj<Stream>, p: *mut usize, at: u64, n: u64, cx: *mut usize) -> u32 {
    put(cx, 0);
    match at.checked_add(n) {
        Some(e) if e <= this.v.data.len() as u64 => {
            put(p, this.v.data.as_ptr() as usize + at as usize);
            S_OK
        }
        _ => {
            put(p, 0);
            FILEFORMAT
        }
    }
}

pub(crate) unsafe extern "C" fn stream_ReleaseFileFragment(_this: usize, _cx: usize) {}

pub(crate) unsafe extern "C" fn stream_GetFileSize(this: &Obj<Stream>, n: *mut u64) -> u32 {
    put(n, this.v.data.len() as u64);
    S_OK
}

pub(crate) unsafe extern "C" fn stream_GetLastWriteTime(this: &Obj<Stream>, t: *mut u64) -> u32 {
    put(t, this.v.time);
    S_OK
}
