//! LZ32: files compressed by Microsoft's COMPRESS (SZDD, crates/szdd),
//! which setup programs copy with LZOpenFile and LZCopy (Office 97's
//! ACME). A compressed file opened with LZOpenFile or LZInit is expanded
//! into memory and read from there through an LZ handle; other files go
//! through to their own handles. WIN16's LZEXPAND is the same for 16-bit
//! programs (userland/win16/src/lz.rs).

use alloc::vec::Vec;

use crate::Global;
use crate::file::{OfStruct, OpenFile, ReadFile, SetFilePointer, WriteFile};
use crate::{cstr, wstr};
use szdd::{LZERROR_BADINHANDLE, LZERROR_READ, LZERROR_WRITE};

/// LZ handles: LZ_BASE + 4 * index. Odd, so never one of W32KERN's
/// handles (multiples of 4), and at or above Windows' LZ_MIN_HANDLE.
const LZ_BASE: u32 = 0x401;

struct Lz {
    data: Vec<u8>,
    pos: usize,
    /// The file it was read from.
    hf: u32,
}

static FILES: Global<Vec<Option<Lz>>> = Global::new(Vec::new());

fn index(h: u32) -> Option<usize> {
    let d = h.checked_sub(LZ_BASE)?;
    (d % 4 == 0).then_some((d / 4) as usize)
}

/// Run `f` on LZ handle `h`'s file, if it is one.
fn with_lz<T>(h: u32, f: impl FnOnce(&mut Lz) -> T) -> Option<T> {
    let i = index(h)?;
    FILES.with(|t| t.get_mut(i).and_then(|x| x.as_mut()).map(f))
}

fn take(h: u32) -> Option<Lz> {
    let i = index(h)?;
    FILES.with(|t| t.get_mut(i).and_then(|x| x.take()))
}

/// The whole of a file, from its start (its file pointer is kept).
fn read_all(hf: u32) -> Option<Vec<u8>> {
    let cur = unsafe { SetFilePointer(hf, 0, core::ptr::null_mut(), 1) };
    if cur == u32::MAX || unsafe { SetFilePointer(hf, 0, core::ptr::null_mut(), 0) } == u32::MAX {
        return None;
    }
    let mut v = Vec::new();
    let mut buf = alloc::vec![0u8; 0x10000];
    let ok = loop {
        let mut n = 0u32;
        if unsafe { ReadFile(hf, buf.as_mut_ptr(), buf.len() as u32, &mut n, 0) } == 0 {
            break false;
        }
        if n == 0 {
            break true;
        }
        v.extend_from_slice(&buf[..n as usize]);
    };
    unsafe { SetFilePointer(hf, cur as i32, core::ptr::null_mut(), 0) };
    ok.then_some(v)
}

/// LZInit: an LZ handle for a compressed file, else the file's own.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZInit(hf: u32) -> i32 {
    if index(hf).is_some() {
        return hf as i32;
    }
    let mut head = [0u8; 14];
    let mut n = 0u32;
    unsafe {
        SetFilePointer(hf, 0, core::ptr::null_mut(), 0);
        if ReadFile(hf, head.as_mut_ptr(), 14, &mut n, 0) == 0 {
            return LZERROR_BADINHANDLE;
        }
        SetFilePointer(hf, 0, core::ptr::null_mut(), 0);
    }
    if !szdd::is_compressed(&head[..n as usize]) {
        return hf as i32;
    }
    let Some(data) = read_all(hf).and_then(|v| szdd::expand(&v)) else { return LZERROR_READ };
    FILES.with(|t| {
        let i = t.iter().position(|x| x.is_none()).unwrap_or_else(|| {
            t.push(None);
            t.len() - 1
        });
        t[i] = Some(Lz { data, pos: 0, hf });
        (LZ_BASE + 4 * i as u32) as i32
    })
}

/// LZOpenFile: OpenFile, and LZInit for a file opened to be read.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZOpenFileA(name: *const u8, of: *mut OfStruct, style: u32) -> i32 {
    let hf = unsafe { OpenFile(name, of, style) };
    // Only files opened for reading are expanded (not OF_WRITE,
    // OF_READWRITE, OF_PARSE, OF_DELETE, OF_CREATE, OF_EXIST).
    if hf == u32::MAX || style & 0x5303 != 0 {
        return hf as i32;
    }
    let h = unsafe { LZInit(hf) };
    if h < 0 {
        crate::handles::CloseHandle(hf);
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZOpenFileW(name: *const u16, of: *mut OfStruct, style: u32) -> i32 {
    let a = crate::z(&crate::text::from_wide(unsafe { wstr(name) }));
    unsafe { LZOpenFileA(a.as_ptr(), of, style) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZSeek(h: u32, off: i32, origin: u32) -> i32 {
    with_lz(h, |l| {
        let base = match origin {
            1 => l.pos as i64,
            2 => l.data.len() as i64,
            _ => 0,
        };
        let p = base + off as i64;
        if p < 0 || p > l.data.len() as i64 {
            return szdd::LZERROR_BADVALUE;
        }
        l.pos = p as usize;
        p as i32
    })
    .unwrap_or_else(|| match unsafe { SetFilePointer(h, off, core::ptr::null_mut(), origin) } {
        u32::MAX => LZERROR_BADINHANDLE,
        p => p as i32,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZRead(h: u32, buf: *mut u8, n: i32) -> i32 {
    let n = n.max(0) as usize;
    with_lz(h, |l| {
        let k = n.min(l.data.len().saturating_sub(l.pos));
        unsafe { core::ptr::copy_nonoverlapping(l.data.as_ptr().add(l.pos), buf, k) };
        l.pos += k;
        k as i32
    })
    .unwrap_or_else(|| {
        let mut r = 0u32;
        if unsafe { ReadFile(h, buf, n as u32, &mut r, 0) } == 0 { LZERROR_READ } else { r as i32 }
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LZClose(h: u32) {
    let hf = take(h).map_or(h, |l| l.hf);
    crate::handles::CloseHandle(hf);
}

/// LZCopy: write the expanded data (or a copy) to `dst`; the bytes
/// written.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LZCopy(src: u32, dst: u32) -> i32 {
    let h = unsafe { LZInit(src) };
    if h < 0 {
        return h;
    }
    let data = match take(h as u32) {
        Some(l) => l.data,
        None => match read_all(src) {
            Some(d) => d,
            None => return LZERROR_READ,
        },
    };
    let mut put = 0u32;
    if unsafe { WriteFile(dst, data.as_ptr(), data.len() as u32, &mut put, 0) } == 0 || put as usize != data.len() {
        return LZERROR_WRITE;
    }
    data.len() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyLZFile(src: u32, dst: u32) -> i32 {
    unsafe { LZCopy(src, dst) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LZStart() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LZDone() {}

/// The name a file has once expanded: its own, or for a compressed file
/// whose name ends in "_", that with the character COMPRESS kept.
fn expanded_name(name: &[u8]) -> Vec<u8> {
    let mut head = [0u8; 14];
    let mut n = 0u32;
    let zp = crate::z(name);
    let h = unsafe { crate::file::CreateFileA(zp.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h != u32::MAX as usize {
        unsafe { ReadFile(h as u32, head.as_mut_ptr(), 14, &mut n, 0) };
        crate::handles::CloseHandle(h as u32);
    }
    szdd::expanded_name(name, &head[..n as usize])
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetExpandedNameA(src: *const u8, dst: *mut u8) -> i32 {
    let n = expanded_name(unsafe { cstr(src) });
    unsafe { crate::put_str(&n, dst, 260) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetExpandedNameW(src: *const u16, dst: *mut u16) -> i32 {
    let n = expanded_name(&crate::text::from_wide(unsafe { wstr(src) }));
    let w = crate::text::to_wide(&n);
    let k = w.len().min(259);
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), dst, k);
        *dst.add(k) = 0;
    }
    1
}
