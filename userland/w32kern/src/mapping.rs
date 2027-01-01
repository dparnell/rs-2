//! File mappings: CreateFileMapping, MapViewOfFile and friends.
//!
//! A mapping of the paging file (INVALID_HANDLE_VALUE) is OS/2 shared
//! memory, named `\SHAREMEM\W32\name` when it has a name, so that every
//! view of it, in any process, is the same memory. A mapping of a file is
//! read into a view (OS/2 has no mapped files): a view with FILE_MAP_WRITE
//! is written back to the file by FlushViewOfFile and UnmapViewOfFile;
//! views do not see each other's changes before that. A SEC_RESERVE
//! mapping's pages are reserved until VirtualAlloc commits them (in any
//! process: OS/2 keeps shared pages' state with the memory). A SEC_IMAGE
//! mapping's view is the PE file laid out as its image (not relocated).
//!
//! A 64-bit program's file views are the kernel's (kernel/src/vmfile.rs),
//! above 4 GB: read as they are touched, all views of a file the same
//! memory, in step with ReadFile and WriteFile.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::handles::{self, Obj, INVALID_HANDLE_VALUE};
use crate::{err, fail, Global, FALSE, TRUE};

pub struct Mapping {
    /// The file (our own duplicate of its handle), or None for memory.
    hf: Option<u32>,
    size: u32,
    /// The shared memory of a paging file mapping.
    shared: u32,
    /// SEC_IMAGE.
    image: bool,
    /// The handle has no FILE_MAP_WRITE: Chromium passes such to its
    /// renderers, and makes sure that no writable one can be had of it.
    pub read_only: bool,
}

/// This process' shared memory: (address, the mappings of it). Memory
/// opened again by its name is at the same address, and one DosFreeMem
/// takes it away: only the last mapping may (Office's programs open the
/// cache of toolbar pictures they use twice).
static SHARED: Global<Vec<(u32, u32)>> = Global::new(Vec::new());

/// A mapping of the shared memory that `get` gets. Getting and counting are
/// one step: between them another thread could let the same memory's last
/// mapping go, and the memory with it.
fn shared_mapping(size: u32, get: impl FnOnce() -> Option<*mut u8>) -> Option<Mapping> {
    let a = SHARED.with(|v| {
        let a = get()? as u32;
        match v.iter_mut().find(|e| e.0 == a) {
            Some(e) => e.1 += 1,
            None => v.push((a, 1)),
        }
        Some(a)
    })?;
    Some(Mapping { hf: None, size, shared: a, image: false, read_only: false })
}

/// A mapping goes, and with the last one the memory, unless `kept`.
pub fn let_go(a: u32, kept: bool) {
    SHARED.with(|v| {
        if let Some(i) = v.iter().position(|e| e.0 == a) {
            v[i].1 -= 1;
            if v[i].1 != 0 {
                return;
            }
            v.remove(i);
        }
        if !kept {
            unsafe { os2::DosFreeMem(a as *mut u8) };
        }
    })
}

impl Mapping {
    /// Its shared memory and size, if it is of that.
    pub fn memory(&self) -> Option<(u32, u32)> {
        (self.shared != 0).then_some((self.shared, self.size))
    }

    /// Its file and size, if it is of one (and not an image's).
    pub fn of_file(&self) -> Option<(u32, u32)> {
        self.hf.filter(|_| !self.image).map(|hf| (hf, self.size))
    }

    /// Another mapping of the same, for reading only.
    pub fn for_reading(&self) -> Option<Mapping> {
        let mut m = match self.hf {
            None => shared_mapping(self.size, || Some(self.shared as *mut u8))?,
            Some(hf) => {
                let mut dup = 0xffff_ffffu32;
                if unsafe { os2::DosDupHandle(hf, &mut dup) } != 0 {
                    return None;
                }
                Mapping { hf: Some(dup), size: self.size, shared: 0, image: self.image, read_only: false }
            }
        };
        m.read_only = true;
        Some(m)
    }
}

/// Another process's mapping of shared memory.
pub fn inherited(a: u32, size: u32, read_only: bool) -> Option<Mapping> {
    let p = a as *mut u8;
    let mut m = shared_mapping(size, || (unsafe { os2::DosGetSharedMem(p, os2::PAG_READ | os2::PAG_WRITE) } == 0).then_some(p))?;
    m.read_only = read_only;
    Some(m)
}

/// A mapping of the file `hf`, which is this process's own already.
pub fn of_handle(hf: u32, size: u32, read_only: bool) -> Mapping {
    Mapping { hf: Some(hf), size, shared: 0, image: false, read_only }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if let Some(hf) = self.hf {
            unsafe { os2::DosClose(hf) };
        }
        if self.shared != 0 {
            crate::dup::let_go_memory(self.shared);
        }
    }
}

struct View {
    addr: usize,
    map: Arc<Mapping>,
    offset: u32,
    len: u32,
    write: bool,
    /// The kernel's view, above 4 GB.
    high: bool,
}

#[cfg(target_arch = "x86_64")]
mod high {
    unsafe extern "C" {
        #[link_name = "RS2API.729"]
        fn Rs2MapFile(p: *mut usize, hf: u32, off: usize, cb: usize, fl: u32) -> u32;
        #[link_name = "RS2API.730"]
        fn Rs2SyncFile(p: usize, cb: usize) -> u32;
        #[link_name = "RS2API.731"]
        fn Rs2UnmapFile(p: usize, cb: usize) -> u32;
        #[link_name = "RS2API.738"]
        fn Rs2MapShared(p: *mut usize, addr: u32, cb: u32, prot: u32) -> u32;
    }
    /// One more view of shared memory, at `at` if that is not 0.
    pub fn again(at: usize, addr: u32, len: u32, write: bool) -> Result<usize, u32> {
        let mut p = at;
        let prot = if write { os2::PAG_READ | os2::PAG_WRITE } else { os2::PAG_READ };
        match unsafe { Rs2MapShared(&mut p, addr, len, prot) } {
            0 => Ok(p),
            e => Err(e),
        }
    }
    pub fn map(hf: u32, off: u32, len: u32, write: bool, copy: bool) -> Result<usize, u32> {
        let mut p = 0;
        match unsafe { Rs2MapFile(&mut p, hf, off as usize, len as usize, write as u32 | (copy as u32) << 1) } {
            0 => Ok(p),
            e => Err(e),
        }
    }
    pub fn sync(p: usize, n: usize) {
        unsafe { Rs2SyncFile(p, n) };
    }
    pub fn unmap(p: usize, n: usize) {
        unsafe { Rs2UnmapFile(p, n) };
    }
}
#[cfg(not(target_arch = "x86_64"))]
mod high {
    pub fn sync(_: usize, _: usize) {}
    pub fn unmap(_: usize, _: usize) {}
}

static VIEWS: Global<Vec<View>> = Global::new(Vec::new());

const FILE_MAP_WRITE: u32 = 2;
const ERROR_ALREADY_EXISTS: u32 = 183;
const SEC_IMAGE: u32 = 0x100_0000;
const SEC_RESERVE: u32 = 0x400_0000;
const OBJ_GETTABLE: u32 = 0x100;
const OBJ_GIVEABLE: u32 = 0x200;

fn shared_name(name: &[u8]) -> Vec<u8> {
    let mut n = b"\\SHAREMEM\\W32\\".to_vec();
    for &c in name {
        n.push(match c {
            b'\\' | b'/' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|' | b' ' => b'_',
            c => c.to_ascii_uppercase(),
        });
    }
    n.push(0);
    n
}

fn file_size(hf: u32) -> u32 {
    let mut b = [0u8; 24];
    if unsafe { os2::DosQueryFileInfo(hf, 1, b.as_mut_ptr(), 24) } != 0 {
        return 0;
    }
    u32::from_le_bytes(b[12..16].try_into().unwrap())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFileMappingA(h: u32, sa: usize, prot: u32, size_hi: u32, size_lo: u32, name: *const u8) -> usize {
    handles::with_sa(unsafe { create(h, prot, size_hi, size_lo, name) }, sa)
}

/// The shared memory of a name, if there is some.
fn named(n: &[u8]) -> Option<*mut u8> {
    let mut p: *mut u8 = core::ptr::null_mut();
    (unsafe { os2::DosGetNamedSharedMem(&mut p, n.as_ptr(), os2::PAG_READ | os2::PAG_WRITE) } == 0).then_some(p)
}

unsafe fn create(h: u32, prot: u32, size_hi: u32, size_lo: u32, name: *const u8) -> usize {
    if size_hi != 0 {
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    crate::set_error(0);
    if h == INVALID_HANDLE_VALUE || h == 0 {
        if size_lo == 0 {
            return fail(err::INVALID_PARAMETER, 0);
        }
        let mut p: *mut u8 = core::ptr::null_mut();
        // SEC_RESERVE: the pages are only reserved, for VirtualAlloc to
        // commit (MAPI's shared heap: whoever finds it reserved sets it up).
        let commit = if prot & SEC_RESERVE != 0 { 0 } else { os2::PAG_COMMIT };
        let flags = os2::PAG_READ | os2::PAG_WRITE | commit;
        let n = (!name.is_null()).then(|| shared_name(unsafe { crate::cstr(name) }));
        let mut existed = false;
        // (Another process may make or free the name's memory between the
        // two calls.)
        let m = shared_mapping(size_lo, || match &n {
            None => (unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), size_lo, flags | OBJ_GETTABLE | OBJ_GIVEABLE) } == 0).then_some(p),
            Some(n) => (0..100).find_map(|_| {
                if let Some(p) = named(n) {
                    existed = true;
                    return Some(p);
                }
                // (gettable: a child that inherits the handle gets it
                // by its address, as a nameless one)
                (unsafe { os2::DosAllocSharedMem(&mut p, n.as_ptr(), size_lo, flags | OBJ_GETTABLE | OBJ_GIVEABLE) } == 0).then_some(p)
            }),
        });
        let Some(m) = m else { return fail(err::NOT_ENOUGH_MEMORY, 0) };
        let h = handles::add(Obj::Mapping(Arc::new(m)));
        if existed {
            crate::set_error(ERROR_ALREADY_EXISTS);
        }
        return crate::handle(h);
    }
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, 0) };
    let mut dup = 0xffff_ffffu32;
    if unsafe { os2::DosDupHandle(hf, &mut dup) } != 0 {
        return fail(err::INVALID_HANDLE, 0);
    }
    let has = file_size(dup);
    let size = if size_lo != 0 { size_lo } else { has };
    // PAGE_READWRITE, PAGE_EXECUTE_READWRITE: the file grows to the
    // mapping's size.
    if size > has && prot & 0x44 != 0 {
        unsafe { os2::DosSetFileSize(dup, size) };
    }
    if size == 0 {
        unsafe { os2::DosClose(dup) };
        // ERROR_FILE_INVALID: an empty file cannot be mapped.
        return fail(1006, 0);
    }
    crate::handle(handles::add(Obj::Mapping(Arc::new(Mapping { hf: Some(dup), size, shared: 0, image: prot & SEC_IMAGE != 0, read_only: false }))))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFileMappingW(h: u32, sa: usize, prot: u32, size_hi: u32, size_lo: u32, name: *const u16) -> usize {
    let n = (!name.is_null()).then(|| crate::z(&crate::text::from_wide(unsafe { crate::wstr(name) })));
    unsafe { CreateFileMappingA(h, sa, prot, size_hi, size_lo, n.as_ref().map_or(core::ptr::null(), |v| v.as_ptr())) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenFileMappingA(_access: u32, inherit: i32, name: *const u8) -> usize {
    handles::inheritable(unsafe { open_file_mapping(name) }, inherit)
}

unsafe fn open_file_mapping(name: *const u8) -> usize {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let n = shared_name(unsafe { crate::cstr(name) });
    let Some(mut m) = shared_mapping(0, || named(&n)) else { return fail(err::FILE_NOT_FOUND, 0) };
    // Its size: as far as the object goes.
    let mut size = 0xffff_ffffu32;
    let mut fl = 0u32;
    unsafe { os2::DosQueryMem(m.shared as *mut u8, &mut size, &mut fl) };
    m.size = size;
    crate::handle(handles::add(Obj::Mapping(Arc::new(m))))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> usize {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let n = crate::z(&crate::text::from_wide(unsafe { crate::wstr(name) }));
    unsafe { OpenFileMappingA(access, inherit, n.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MapViewOfFileEx(h: u32, access: u32, off_hi: u32, off_lo: u32, n: usize, at: usize) -> usize {
    let Some(Obj::Mapping(m)) = handles::get(h) else { return fail(err::INVALID_HANDLE, 0) };
    if off_hi != 0 || off_lo >= m.size {
        return fail(err::INVALID_PARAMETER, 0);
    }
    if let (true, Some(hf)) = (m.image, m.hf) {
        let (addr, len) = match crate::process::lay_out(hf, |_| false) {
            Ok(Some(x)) => x,
            Ok(None) => return 0,
            Err(e) => return fail(e, 0),
        };
        VIEWS.with(|v| v.push(View { addr: addr as usize, map: m, offset: 0, len, write: false, high: false }));
        return addr as usize;
    }
    let len = if n == 0 { m.size - off_lo } else { (n.min((m.size - off_lo) as usize)) as u32 };
    // (FILE_MAP_ALL_ACCESS has FILE_MAP_COPY's bit too: only that alone
    // is a copy.)
    let write = access & FILE_MAP_WRITE != 0;
    if write && m.read_only {
        return fail(err::ACCESS_DENIED, 0);
    }
    #[cfg(target_arch = "x86_64")]
    if let Some(hf) = m.hf {
        if off_lo % 0x1_0000 != 0 {
            return fail(1132, 0); // ERROR_MAPPED_ALIGNMENT
        }
        // (FILE_MAP_COPY alone: 1.)
        match high::map(hf, off_lo, len, write, access & 0x1f == 1) {
            Ok(addr) if at == 0 || at == addr => {
                if crate::file::file_trace() {
                    crate::trace(alloc::format!("w32: MapViewOfFile {h:#x} {off_lo:#x}+{len:#x} of {:#x} -> {addr:#x}", m.size).as_bytes());
                }
                VIEWS.with(|v| v.push(View { addr, map: m, offset: off_lo, len, write, high: true }));
                return addr;
            }
            // Not where it is wanted.
            Ok(addr) => {
                high::unmap(addr, len as usize);
                return fail(err::INVALID_ADDRESS, 0);
            }
            Err(e) => return fail(e, 0),
        }
    }
    // Shared memory is at one address in all processes. A second view of it
    // gets another one, as every view does on Windows: programs keep what
    // they know about their views by address (Chromium).
    #[cfg(target_arch = "x86_64")]
    if m.hf.is_none() {
        let first = m.shared as usize;
        // (Or where the program wants it: Cygwin's, above 4 GB.)
        if at > u32::MAX as usize || at == 0 && VIEWS.with(|v| v.iter().any(|v| !v.high && v.map.hf.is_none() && v.map.shared as usize == first)) {
            if off_lo % 0x1_0000 != 0 {
                return fail(1132, 0); // ERROR_MAPPED_ALIGNMENT
            }
            return match high::again(at, m.shared + off_lo, len, write) {
                Ok(addr) => {
                    VIEWS.with(|v| v.push(View { addr, map: m, offset: off_lo, len, write, high: true }));
                    addr
                }
                Err(e) => fail(e, 0),
            };
        }
    }
    let _ = at;
    let addr = match m.hf {
        None => (m.shared + off_lo) as usize,
        Some(hf) => {
            let mut p: *mut u8 = core::ptr::null_mut();
            let size = len.next_multiple_of(0x1000);
            if unsafe { os2::DosAllocMem(&mut p, size, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_EXECUTE | os2::PAG_COMMIT) } != 0 {
                return fail(err::NOT_ENOUGH_MEMORY, 0);
            }
            let mut cur = 0u32;
            let mut got = 0u32;
            unsafe {
                os2::DosSetFilePtr(hf, 0, 1, &mut cur);
                let mut x = 0;
                os2::DosSetFilePtr(hf, off_lo as i32, 0, &mut x);
                os2::DosRead(hf, p, len, &mut got);
                os2::DosSetFilePtr(hf, cur as i32, 0, &mut x);
            }
            p as usize
        }
    };
    if crate::file::file_trace() {
        crate::trace(alloc::format!("w32: MapViewOfFile {h:#x} {off_lo:#x}+{len:#x} of {:#x} file {} -> {addr:#x}", m.size, m.hf.is_some()).as_bytes());
    }
    VIEWS.with(|v| v.push(View { addr, map: m.clone(), offset: off_lo, len, write, high: false }));
    addr
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MapViewOfFile(h: u32, access: u32, off_hi: u32, off_lo: u32, n: usize) -> usize {
    unsafe { MapViewOfFileEx(h, access, off_hi, off_lo, n, 0) }
}

/// Write a file view's bytes [from, from + n) back.
fn write_back(v: &View, from: usize, n: usize) {
    let Some(hf) = v.map.hf else { return };
    if !v.write {
        return;
    }
    let start = from.max(v.addr);
    let end = from.saturating_add(n).min(v.addr + v.len as usize);
    if end <= start {
        return;
    }
    if v.high {
        return high::sync(start, end - start);
    }
    let mut cur = 0u32;
    let mut x = 0u32;
    let mut done = 0u32;
    unsafe {
        os2::DosSetFilePtr(hf, 0, 1, &mut cur);
        os2::DosSetFilePtr(hf, (v.offset as usize + start - v.addr) as i32, 0, &mut x);
        os2::DosWrite(hf, start as *const u8, (end - start) as u32, &mut done);
        os2::DosSetFilePtr(hf, cur as i32, 0, &mut x);
    }
}

/// The view above 4 GB that `addr` is in: where it starts and ends, and
/// whether it may be written to.
#[cfg(target_arch = "x86_64")]
pub fn high_view(addr: usize) -> Option<(usize, usize, bool)> {
    VIEWS.with(|vs| vs.iter().find(|v| v.high && addr >= v.addr && addr < v.addr + (v.len as usize).next_multiple_of(0x1000)).map(|v| (v.addr, v.addr + (v.len as usize).next_multiple_of(0x1000), v.write)))
}

/// The process ends: what it wrote to views still mapped goes to their
/// files. The views stay: other threads still run, and may use them until
/// the process is gone (Chromium's do).
pub(crate) fn write_all_back() {
    VIEWS.with(|vs| vs.iter().for_each(|v| write_back(v, v.addr, v.len as usize)));
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushViewOfFile(addr: usize, n: usize) -> i32 {
    let found = VIEWS.with(|vs| {
        let v = vs.iter().find(|v| addr >= v.addr && addr < v.addr + v.len.max(1) as usize)?;
        write_back(v, addr, if n == 0 { v.len as usize } else { n });
        Some(())
    });
    if found.is_some() { TRUE } else { fail(err::INVALID_ADDRESS, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnmapViewOfFile(addr: usize) -> i32 {
    let v = VIEWS.with(|vs| {
        let i = vs.iter().position(|v| addr >= v.addr && addr < v.addr + v.len.max(1) as usize)?;
        Some(vs.remove(i))
    });
    let Some(v) = v else { return fail(err::INVALID_ADDRESS, FALSE) };
    if crate::file::file_trace() {
        crate::trace(alloc::format!("w32: UnmapViewOfFile {addr:#x}").as_bytes());
    }
    if v.high {
        high::unmap(v.addr, v.len as usize);
    } else if v.map.hf.is_some() {
        write_back(&v, v.addr, v.len as usize);
        unsafe { os2::DosFreeMem(v.addr as *mut u8) };
    }
    TRUE
}

/// Rs2W32QuerySection(h, out), for NTDLL's NtQuerySection: the mapping's
/// size and SEC_* (SEC_COMMIT, SEC_FILE, SEC_IMAGE).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32QuerySection(h: u32, out: *mut [u32; 2]) -> i32 {
    let Some(Obj::Mapping(m)) = handles::get(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let kind = if m.image { SEC_IMAGE | 0x80_0000 } else if m.hf.is_some() { 0x880_0000 } else { 0x800_0000 };
    unsafe { *out = [m.size, kind] };
    TRUE
}
