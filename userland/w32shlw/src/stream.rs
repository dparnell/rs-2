//! Streams (IStream) on files and on memory: SHCreateStreamOnFile and
//! SHCreateMemStream.

use alloc::boxed::Box;
use alloc::vec::Vec;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, fl: u32, t: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, p: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, p: *const u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointerEx"]
    fn SetFilePointerEx(h: u32, dist: i64, new: *mut i64, from: u32) -> i32;
    #[link_name = "W32KERN.SetEndOfFile"]
    fn SetEndOfFile(h: u32) -> i32;
    #[link_name = "W32KERN.GetFileSizeEx"]
    fn GetFileSizeEx(h: u32, size: *mut i64) -> i32;
    #[link_name = "W32KERN.GetFileTime"]
    fn GetFileTime(h: u32, created: *mut u64, used: *mut u64, written: *mut u64) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32OLE.CoTaskMemAlloc"]
    fn CoTaskMemAlloc(n: usize) -> *mut u8;
}

const E_NOINTERFACE: u32 = 0x8000_4002;
const E_POINTER: u32 = 0x8000_4003;
const E_NOTIMPL: u32 = 0x8000_4001;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const STG_E_INVALIDFUNCTION: u32 = 0x8003_0001;

enum On {
    File { h: u32, name: Vec<u16>, mode: u32 },
    Memory(Vec<u8>, usize),
}

#[repr(C)]
struct Stream {
    vtbl: *const usize,
    refs: u32,
    on: On,
}

fn last() -> u32 {
    match unsafe { GetLastError() } {
        0 => 0x8000_4005,
        e => 0x8007_0000 | e & 0xffff,
    }
}

/// The table's entries: on x86, code that takes the arguments from the
/// stack; on x64 the function itself.
#[cfg(target_arch = "x86_64")]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(concat!(stringify!($label), ":"), "jmp {f}", f = sym $target);
        unsafe extern "C" {
            fn $label();
        }
    };
}
#[cfg(target_arch = "x86")]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(
            concat!(stringify!($label), ":"),
            "push ebp",
            "mov ebp, esp",
            "push esi",
            "push edi",
            "sub esp, {sz}",
            "and esp, -16",
            "mov ecx, {n}",
            "lea esi, [ebp+8]",
            "mov edi, esp",
            "cld",
            "rep movsd",
            "call {f}",
            "lea esp, [ebp-8]",
            "pop edi",
            "pop esi",
            "pop ebp",
            "ret {r}",
            f = sym $target,
            n = const $n,
            sz = const (($n * 4 + 15) & !15),
            r = const ($n * 4),
        );
        unsafe extern "C" {
            fn $label();
        }
    };
}

fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

impl Stream {
    fn read(&mut self, p: *mut u8, n: u32) -> Result<u32, u32> {
        match &mut self.on {
            On::File { h, .. } => {
                let mut got = 0;
                if unsafe { ReadFile(*h, p, n, &mut got, 0) } == 0 { Err(last()) } else { Ok(got) }
            }
            On::Memory(v, at) => {
                let k = v.len().saturating_sub(*at).min(n as usize);
                unsafe { core::ptr::copy_nonoverlapping(v.as_ptr().add(*at), p, k) };
                *at += k;
                Ok(k as u32)
            }
        }
    }

    fn size(&self) -> u64 {
        match &self.on {
            On::File { h, .. } => {
                let mut n = 0i64;
                unsafe { GetFileSizeEx(*h, &mut n) };
                n as u64
            }
            On::Memory(v, _) => v.len() as u64,
        }
    }

    fn seek(&mut self, d: i64, from: u32) -> Result<u64, u32> {
        match &mut self.on {
            On::File { h, .. } => {
                let mut p = 0i64;
                if unsafe { SetFilePointerEx(*h, d, &mut p, from) } == 0 { Err(last()) } else { Ok(p as u64) }
            }
            On::Memory(v, at) => {
                let base = match from {
                    0 => 0,
                    1 => *at as i64,
                    2 => v.len() as i64,
                    _ => return Err(STG_E_INVALIDFUNCTION),
                };
                *at = base.checked_add(d).filter(|p| (0..1 << 31).contains(p)).ok_or(STG_E_INVALIDFUNCTION)? as usize;
                Ok(*at as u64)
            }
        }
    }
}

fn query(this: *mut Stream, iid: *const [u32; 4], o: *mut usize) -> u32 {
    if iid.is_null() || o.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    // IUnknown, IStream, ISequentialStream.
    let known = [[0, 0, 0xc0, 0x4600_0000], [0xc, 0, 0xc0, 0x4600_0000], [0x0c73_3a30, 0x11ce_2a1c, 0xaa00_e5ad, 0x3d77_4400]];
    if known.contains(&g) {
        unsafe { (*this).refs += 1 };
        put(o, this as usize);
        0
    } else {
        put(o, 0);
        E_NOINTERFACE
    }
}
extern "stdcall" fn s_query(this: *mut Stream, iid: *const [u32; 4], o: *mut usize) -> u32 {
    query(this, iid, o)
}
extern "stdcall" fn s_add_ref(this: &mut Stream) -> u32 {
    this.refs += 1;
    this.refs
}
extern "stdcall" fn s_release(this: *mut Stream) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            if let On::File { h, .. } = Box::from_raw(this).on {
                CloseHandle(h);
            }
        }
        n
    }
}
/// S_FALSE if there was less than asked for.
extern "stdcall" fn s_read(this: &mut Stream, p: *mut u8, n: u32, got: *mut u32) -> u32 {
    match this.read(p, n) {
        Ok(k) => {
            put(got, k);
            (k < n) as u32
        }
        Err(e) => {
            put(got, 0);
            e
        }
    }
}
extern "stdcall" fn s_write(this: &mut Stream, p: *const u8, n: u32, done: *mut u32) -> u32 {
    match &mut this.on {
        On::File { h, .. } => {
            let mut k = 0;
            let r = unsafe { WriteFile(*h, p, n, &mut k, 0) };
            put(done, k);
            if r == 0 { last() } else { 0 }
        }
        On::Memory(v, at) => {
            let end = *at + n as usize;
            if end > v.len() {
                if v.try_reserve(end - v.len()).is_err() {
                    return E_OUTOFMEMORY;
                }
                v.resize(end, 0);
            }
            unsafe { core::ptr::copy_nonoverlapping(p, v.as_mut_ptr().add(*at), n as usize) };
            *at = end;
            put(done, n);
            0
        }
    }
}
extern "stdcall" fn s_seek(this: &mut Stream, d: i64, from: u32, o: *mut u64) -> u32 {
    match this.seek(d, from) {
        Ok(p) => {
            put(o, p);
            0
        }
        Err(e) => e,
    }
}
extern "stdcall" fn s_set_size(this: &mut Stream, n: u64) -> u32 {
    if let On::Memory(v, _) = &mut this.on {
        v.resize(if n >> 32 != 0 { return E_OUTOFMEMORY } else { n as usize }, 0);
        return 0;
    }
    let Ok(was) = this.seek(0, 1) else { return last() };
    let On::File { h, .. } = this.on else { return 0 };
    let r = this.seek(n as i64, 0).map(|_| if unsafe { SetEndOfFile(h) } == 0 { last() } else { 0 });
    let _ = this.seek(was as i64, 0);
    r.unwrap_or_else(|e| e)
}
extern "stdcall" fn s_copy_to(this: &mut Stream, to: usize, mut left: u64, rd: *mut u64, wr: *mut u64) -> u32 {
    let mut b = alloc::vec![0u8; 1 << 16];
    let (mut r, mut w, mut e) = (0u64, 0u64, 0);
    let write: extern "stdcall" fn(usize, *const u8, u32, *mut u32) -> u32 = unsafe { core::mem::transmute(*(*(to as *const *const usize)).add(4)) };
    while left > 0 {
        let k = match this.read(b.as_mut_ptr(), left.min(1 << 16) as u32) {
            Ok(0) => break,
            Ok(k) => k,
            Err(x) => {
                e = x;
                break;
            }
        };
        (r, left) = (r + k as u64, left - k as u64);
        let mut n = 0;
        e = write(to, b.as_ptr(), k, &mut n);
        w += n as u64;
        if e & 0x8000_0000 != 0 {
            break;
        }
    }
    put(rd, r);
    put(wr, w);
    e
}
extern "stdcall" fn s_fine(_this: usize, _flags: u32) -> u32 {
    0
}
extern "stdcall" fn s_revert(_this: usize) -> u32 {
    0
}
extern "stdcall" fn s_lock(_this: usize, _a: u32, _b: u32, _c: u32, _d: u32, _t: u32) -> u32 {
    E_NOTIMPL
}
/// STATSTG: name, type, size, three times, mode, locks, class, state (in
/// Win64 a longer name pointer, and all from the size on aligned to 8).
const STATSTG: usize = crate::at(18, 20);

extern "stdcall" fn s_stat(this: &mut Stream, o: *mut [u32; STATSTG], flag: u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let n = this.size();
    let mut v = [0u32; STATSTG];
    const K: usize = crate::at(0, 2);
    v[crate::W / 4] = 2;
    (v[2 + K], v[3 + K]) = (n as u32, (n >> 32) as u32);
    if let On::File { h, name, mode } = &this.on {
        let mut t = [0u64; 3];
        unsafe { GetFileTime(*h, &mut t[2], &mut t[1], &mut t[0]) };
        (0..3).for_each(|i| (v[4 + K + i * 2], v[5 + K + i * 2]) = (t[i] as u32, (t[i] >> 32) as u32));
        v[10 + K] = *mode;
        if flag & 1 == 0 {
            unsafe {
                let p = CoTaskMemAlloc(name.len() * 2) as *mut u16;
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                core::ptr::copy_nonoverlapping(name.as_ptr(), p, name.len());
                (v.as_mut_ptr() as *mut usize).write_unaligned(p as usize);
            }
        }
    }
    put(o, v);
    0
}
extern "stdcall" fn s_clone(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    E_NOTIMPL
}

thunk!(__sh_query, s_query, 3);
thunk!(__sh_add_ref, s_add_ref, 1);
thunk!(__sh_release, s_release, 1);
thunk!(__sh_read, s_read, 4);
thunk!(__sh_write, s_write, 4);
thunk!(__sh_seek, s_seek, 5);
thunk!(__sh_set_size, s_set_size, 3);
thunk!(__sh_copy_to, s_copy_to, 6);
thunk!(__sh_fine, s_fine, 2);
thunk!(__sh_revert, s_revert, 1);
thunk!(__sh_lock, s_lock, 6);
thunk!(__sh_stat, s_stat, 3);
thunk!(__sh_clone, s_clone, 2);

struct Vtbl([unsafe extern "C" fn(); 14]);
static VTBL: Vtbl = Vtbl([
    __sh_query, __sh_add_ref, __sh_release, __sh_read, __sh_write, __sh_seek, __sh_set_size, __sh_copy_to, __sh_fine, __sh_revert, __sh_lock, __sh_lock, __sh_stat, __sh_clone,
]);

fn new(on: On) -> usize {
    Box::into_raw(Box::new(Stream { vtbl: VTBL.0.as_ptr() as *const usize, refs: 1, on })) as usize
}

fn on_file(name: *const u16, mode: u32, attrs: u32, how: u32, o: *mut usize) -> u32 {
    if o.is_null() || name.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    let access = [0x8000_0000u32, 0x4000_0000, 0xc000_0000, 0x8000_0000][(mode & 3) as usize];
    let share = match mode & 0x70 {
        0x10 => 0,
        0x20 => 1,
        0x30 => 2,
        _ => 3,
    };
    let h = unsafe { CreateFileW(name, access, share, 0, how, attrs, 0) };
    if h == u32::MAX {
        return last();
    }
    let mut n: Vec<u16> = unsafe { (0..).map(|i| *name.add(i)).take_while(|&c| c != 0).collect() };
    n.push(0);
    put(o, new(On::File { h, name: n, mode }));
    0
}

/// STGM_CREATE makes it anew; otherwise it must be there.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SHCreateStreamOnFileW(name: *const u16, mode: u32, o: *mut usize) -> u32 {
    on_file(name, mode, 0x80, if mode & 0x1000 != 0 { 2 } else { 3 }, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SHCreateStreamOnFileA(name: *const u8, mode: u32, o: *mut usize) -> u32 {
    if name.is_null() {
        return E_POINTER;
    }
    let mut w = [0u16; 261];
    unsafe { MultiByteToWideChar(0, 0, name, -1, w.as_mut_ptr(), 260) };
    SHCreateStreamOnFileW(w.as_ptr(), mode, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SHCreateStreamOnFileEx(name: *const u16, mode: u32, attrs: u32, create: i32, _template: usize, o: *mut usize) -> u32 {
    let how = match (mode & 0x1000 != 0, create != 0) {
        (true, _) => 2,
        (false, true) => 1,
        _ => 3,
    };
    on_file(name, mode, attrs, how, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SHCreateMemStream(p: *const u8, n: u32) -> usize {
    let v = if p.is_null() { Vec::new() } else { unsafe { core::slice::from_raw_parts(p, n as usize) }.to_vec() };
    new(On::Memory(v, 0))
}
