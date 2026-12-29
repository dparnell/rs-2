//! CABINET.DLL's Extract (and DeleteExtractedFiles): the SESSION
//! interface ADVPACK's ExtractFiles uses, so Internet Explorer 5's setup
//! (INSENG through ADVPACK) unpacks its components with it. As Wine
//! documents it: the cabinet's files are listed (EXTRACT_FILLFILELIST:
//! a FILELIST node per file, newest first, FileCount, FileSize) and/or
//! written under Destination (EXTRACT_EXTRACTFILES; a file named in
//! FilterList is written only while its DoExtract is set, which is then
//! cleared). Lists are HeapAlloc memory of the process heap.

use alloc::vec::Vec;

use cab::{Cabinet, Source};

use crate::at;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileA"]
    fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, disp: u32, flags: u32, template: usize) -> usize;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: usize, buf: *mut u8, n: u32, read: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: usize, buf: *const u8, n: u32, written: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointer"]
    fn SetFilePointer(h: usize, lo: i32, hi: *mut i32, how: u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: usize) -> i32;
    #[link_name = "W32KERN.SetFileTime"]
    fn SetFileTime(h: usize, c: *const u32, a: *const u32, w: *const u32) -> i32;
    #[link_name = "W32KERN.DosDateTimeToFileTime"]
    fn DosDateTimeToFileTime(date: u16, time: u16, ft: *mut u32) -> i32;
    #[link_name = "W32KERN.LocalFileTimeToFileTime"]
    fn LocalFileTimeToFileTime(local: *const u32, ft: *mut u32) -> i32;
    #[link_name = "W32KERN.SetFileAttributesA"]
    fn SetFileAttributesA(name: *const u8, attr: u32) -> i32;
    #[link_name = "W32KERN.GetFileAttributesA"]
    fn GetFileAttributesA(name: *const u8) -> u32;
    #[link_name = "W32KERN.CreateDirectoryA"]
    fn CreateDirectoryA(name: *const u8, sa: usize) -> i32;
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> usize;
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(heap: usize, flags: u32, n: usize) -> *mut u8;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: usize, flags: u32, p: *mut u8) -> i32;
}

const INVALID: usize = usize::MAX;
const E_FAIL: u32 = 0x8000_4005;
const EXTRACT_FILLFILELIST: i32 = 1;
const EXTRACT_EXTRACTFILES: i32 = 2;

/// SESSION's offsets.
const S_FILESIZE: usize = 0;
const S_ERROR: usize = 4;
const S_FILELIST: usize = 16;
const S_FILECOUNT: usize = at(20, 24);
const S_OPERATION: usize = at(24, 28);
const S_DESTINATION: usize = at(28, 32);
const S_CURRENTFILE: usize = at(288, 292);
const S_FILTERLIST: usize = at(808, 816);

/// FILELIST: FileName, next, DoExtract.
#[repr(C)]
struct FileList {
    name: *mut u8,
    next: *mut FileList,
    do_extract: i32,
}

struct Handle(usize);

impl Source for Handle {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        if off > i32::MAX as u64 || unsafe { SetFilePointer(self.0, off as i32, core::ptr::null_mut(), 0) } != off as u32 {
            return false;
        }
        let mut got = 0;
        while got < buf.len() {
            let mut n = 0u32;
            if unsafe { ReadFile(self.0, buf[got..].as_mut_ptr(), (buf.len() - got) as u32, &mut n, 0) } == 0 || n == 0 {
                return false;
            }
            got += n as usize;
        }
        true
    }
}

unsafe fn rd<T: Copy>(s: *mut u8, off: usize) -> T {
    unsafe { (s.add(off) as *const T).read_unaligned() }
}

unsafe fn wr<T>(s: *mut u8, off: usize, v: T) {
    unsafe { (s.add(off) as *mut T).write_unaligned(v) }
}

fn z(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.push(0);
    v
}

/// The FilterList node of `name`, if any.
unsafe fn in_list(mut p: *mut FileList, name: &[u8]) -> Option<*mut FileList> {
    while !p.is_null() {
        let n = unsafe { crate::cstr((*p).name) };
        if n.eq_ignore_ascii_case(name) {
            return Some(p);
        }
        p = unsafe { (*p).next };
    }
    None
}

/// Make the directories of `path` (a file's full name).
fn make_dirs(path: &[u8]) {
    for (i, &c) in path.iter().enumerate() {
        if c == b'\\' && i > 2 {
            let d = z(&path[..i]);
            if unsafe { GetFileAttributesA(d.as_ptr()) } == u32::MAX {
                unsafe { CreateDirectoryA(d.as_ptr(), 0) };
            }
        }
    }
}

unsafe fn add_node(session: *mut u8, name: &[u8]) {
    let heap = unsafe { GetProcessHeap() };
    // HEAP_ZERO_MEMORY
    let node = unsafe { HeapAlloc(heap, 8, core::mem::size_of::<FileList>()) } as *mut FileList;
    let s = unsafe { HeapAlloc(heap, 0, name.len() + 1) };
    if node.is_null() || s.is_null() {
        return;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), s, name.len());
        *s.add(name.len()) = 0;
        (*node).name = s;
        (*node).do_extract = 1;
        (*node).next = rd(session, S_FILELIST);
        wr(session, S_FILELIST, node);
        wr(session, S_FILECOUNT, rd::<i32>(session, S_FILECOUNT) + 1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Extract(session: *mut u8, cab: *const u8) -> u32 {
    if session.is_null() || cab.is_null() {
        return E_FAIL;
    }
    let path = z(unsafe { crate::cstr(cab) });
    // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING
    let h = unsafe { CreateFileA(path.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == INVALID {
        return E_FAIL;
    }
    let mut src = Handle(h);
    let Ok(c) = Cabinet::open::<()>(&mut src) else {
        unsafe { CloseHandle(h) };
        return E_FAIL;
    };
    let op: i32 = unsafe { rd(session, S_OPERATION) };
    let filter: *mut FileList = unsafe { rd(session, S_FILTERLIST) };
    let dest = unsafe { crate::cstr(session.add(S_DESTINATION)) }.to_vec();
    // Which files are written, and where.
    let mut targets: Vec<Option<Vec<u8>>> = Vec::with_capacity(c.files.len());
    for f in &c.files {
        unsafe { wr(session, S_FILESIZE, rd::<i32>(session, S_FILESIZE).wrapping_add(f.size as i32)) };
        if op & EXTRACT_FILLFILELIST != 0 {
            unsafe { add_node(session, &f.name) };
        }
        let node = unsafe { in_list(filter, &f.name) };
        let write = (op & EXTRACT_EXTRACTFILES != 0 || node.is_some()) && node.is_none_or(|n| unsafe { (*n).do_extract } != 0);
        if write {
            if let Some(n) = node {
                unsafe { (*n).do_extract = 0 };
            }
            let mut full = dest.clone();
            if !full.is_empty() && !full.ends_with(b"\\") {
                full.push(b'\\');
            }
            full.extend_from_slice(&f.name);
            targets.push(Some(full));
        } else {
            targets.push(None);
        }
    }
    if targets.iter().all(|t| t.is_none()) {
        unsafe { CloseHandle(h) };
        return 0;
    }
    let mut out: Option<(usize, usize)> = None;
    let finish = |o: (usize, usize)| {
        let (i, fh) = o;
        let f = &c.files[i];
        let mut local = [0u32; 2];
        let mut ft = [0u32; 2];
        unsafe {
            if DosDateTimeToFileTime(f.date, f.time, local.as_mut_ptr()) != 0 && LocalFileTimeToFileTime(local.as_ptr(), ft.as_mut_ptr()) != 0 {
                SetFileTime(fh, core::ptr::null(), core::ptr::null(), ft.as_ptr());
            }
            CloseHandle(fh);
        }
        // Read-only, hidden, system, archive as the cabinet keeps them.
        let attr = (f.attribs & 0x27) as u32;
        if attr != 0 {
            if let Some(p) = &targets[i] {
                unsafe { SetFileAttributesA(z(p).as_ptr(), attr) };
            }
        }
    };
    let r = c.extract::<()>(&mut src, &mut |i, data| {
        if out.map(|o| o.0) != Some(i) {
            if let Some(o) = out.take() {
                finish(o);
            }
            let Some(p) = &targets[i] else { return Ok(()) };
            let cur = z(&c.files[i].name);
            unsafe {
                core::ptr::copy_nonoverlapping(cur.as_ptr(), session.add(S_CURRENTFILE), cur.len().min(260));
                *session.add(S_CURRENTFILE + 259) = 0;
            }
            make_dirs(p);
            let pz = z(p);
            // A read-only file from before is replaced.
            unsafe { SetFileAttributesA(pz.as_ptr(), 0x80) };
            // GENERIC_WRITE, CREATE_ALWAYS
            let fh = unsafe { CreateFileA(pz.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0) };
            if fh == INVALID {
                return Err(());
            }
            out = Some((i, fh));
        }
        if let Some((_, fh)) = out {
            let mut n = 0u32;
            if !data.is_empty() && (unsafe { WriteFile(fh, data.as_ptr(), data.len() as u32, &mut n, 0) } == 0 || n != data.len() as u32) {
                return Err(());
            }
        }
        Ok(())
    });
    if let Some(o) = out.take() {
        finish(o);
    }
    unsafe { CloseHandle(h) };
    match r {
        Ok(()) => 0,
        Err(_) => {
            unsafe { wr(session, S_ERROR, 8i32) };
            E_FAIL
        }
    }
}

/// DeleteExtractedFiles: the session's FileList freed.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteExtractedFiles(session: *mut u8) -> u32 {
    if session.is_null() {
        return E_FAIL;
    }
    let heap = unsafe { GetProcessHeap() };
    let mut p: *mut FileList = unsafe { rd(session, S_FILELIST) };
    while !p.is_null() {
        unsafe {
            let next = (*p).next;
            HeapFree(heap, 0, (*p).name);
            HeapFree(heap, 0, p as *mut u8);
            p = next;
        }
    }
    unsafe {
        wr(session, S_FILELIST, core::ptr::null_mut::<FileList>());
        wr(session, S_FILECOUNT, 0i32);
    }
    0
}

/// DllGetVersion: CABINET 5.0. ADVPACK takes Extract from CABINET.DLL
/// only when this says a build above 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetVersion(p: *mut u32) -> u32 {
    if p.is_null() || unsafe { *p } < 20 {
        return 0x8007_0057; // E_INVALIDARG
    }
    unsafe {
        *p.add(1) = 5;
        *p.add(2) = 0;
        *p.add(3) = 2147;
        *p.add(4) = 2; // DLLVER_PLATFORM_NT
    }
    0
}
