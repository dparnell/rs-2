//! OLE32 as far as window programs without COM objects of their own need
//! it: apartments (nothing to set up), the task allocator as an IMalloc,
//! and the FORMATETC enumerator SHELL32 hands out. No class is registered
//! yet: CoCreateInstance says so.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::{CoTaskMemAlloc, CoTaskMemFree, CoTaskMemRealloc, HeapSize, E_INVALIDARG, E_OUTOFMEMORY, GetProcessHeap, S_OK};

const S_FALSE: u32 = 1;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_POINTER: u32 = 0x8000_4003;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;

type Iid = [u32; 4];
const IID_IUNKNOWN: Iid = [0, 0, 0xc0, 0x4600_0000];
const IID_IMALLOC: Iid = [2, 0, 0xc0, 0x4600_0000];
const IID_IENUMFORMATETC: Iid = [0x103, 0, 0xc0, 0x4600_0000];

// ---- Apartments ----

/// CoInitialize calls not matched by CoUninitialize, for S_FALSE. (A
/// process's here, a thread's in Windows; nothing depends on it.)
static INITS: AtomicU32 = AtomicU32::new(0);

fn init() -> u32 {
    if INITS.fetch_add(1, Ordering::Relaxed) == 0 { S_OK } else { S_FALSE }
}

fn uninit() {
    let _ = INITS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
}

#[unsafe(no_mangle)]
pub extern "C" fn CoInitialize(_reserved: usize) -> u32 {
    init()
}

#[unsafe(no_mangle)]
pub extern "C" fn CoInitializeEx(_reserved: usize, _model: u32) -> u32 {
    init()
}

#[unsafe(no_mangle)]
pub extern "C" fn CoUninitialize() {
    uninit();
}

#[unsafe(no_mangle)]
pub extern "C" fn OleInitialize(_reserved: usize) -> u32 {
    init()
}

#[unsafe(no_mangle)]
pub extern "C" fn OleUninitialize() {
    uninit();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CoCreateInstance(_class: *const Iid, _outer: usize, _ctx: u32, _iid: *const Iid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    REGDB_E_CLASSNOTREG
}

// ---- IMalloc ----

#[repr(C)]
struct MallocVtbl {
    query: extern "C" fn(usize, *const Iid, *mut usize) -> u32,
    add_ref: extern "C" fn(usize) -> u32,
    release: extern "C" fn(usize) -> u32,
    alloc: extern "C" fn(usize, usize) -> *mut u8,
    realloc: extern "C" fn(usize, *mut u8, usize) -> *mut u8,
    free: extern "C" fn(usize, *mut u8),
    size: extern "C" fn(usize, *const u8) -> usize,
    did_alloc: extern "C" fn(usize, *const u8) -> i32,
    minimize: extern "C" fn(usize),
}

/// The one object there is.
#[repr(C)]
struct Malloc(&'static MallocVtbl);

static MALLOC: Malloc = Malloc(&MallocVtbl {
    query: m_query,
    add_ref: m_ref,
    release: m_ref,
    alloc: m_alloc,
    realloc: m_realloc,
    free: m_free,
    size: m_size,
    did_alloc: m_did_alloc,
    minimize: m_minimize,
});

/// QueryInterface for an object with one interface; `add` when it is it.
fn query(this: usize, iid: *const Iid, mine: Iid, out: *mut usize, add: impl FnOnce()) -> u32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let ok = [IID_IUNKNOWN, mine].contains(&unsafe { iid.read_unaligned() });
    unsafe { *out = if ok { this } else { 0 } };
    if ok {
        add();
        S_OK
    } else {
        E_NOINTERFACE
    }
}

extern "C" fn m_query(this: usize, iid: *const Iid, out: *mut usize) -> u32 {
    query(this, iid, IID_IMALLOC, out, || ())
}
extern "C" fn m_ref(_this: usize) -> u32 {
    1
}
extern "C" fn m_alloc(_this: usize, n: usize) -> *mut u8 {
    unsafe { CoTaskMemAlloc(n) }
}
extern "C" fn m_realloc(_this: usize, p: *mut u8, n: usize) -> *mut u8 {
    unsafe { CoTaskMemRealloc(p, n) }
}
extern "C" fn m_free(_this: usize, p: *mut u8) {
    unsafe { CoTaskMemFree(p) }
}
extern "C" fn m_size(_this: usize, p: *const u8) -> usize {
    if p.is_null() { usize::MAX } else { unsafe { HeapSize(GetProcessHeap(), 0, p) } }
}
/// -1: it cannot tell.
extern "C" fn m_did_alloc(_this: usize, _p: *const u8) -> i32 {
    -1
}
extern "C" fn m_minimize(_this: usize) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CoGetMalloc(_ctx: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = &raw const MALLOC as usize };
    S_OK
}

// ---- IEnumFORMATETC ----

/// FORMATETC; `device` is a DVTARGETDEVICE (its size first) in task
/// memory, the receiver's to free.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Format {
    format: u16,
    device: *mut u8,
    aspect: u32,
    index: i32,
    medium: u32,
}

const _: () = assert!(size_of::<Format>() == 32);

/// A copy with a target device of its own.
unsafe fn copy(f: &Format) -> Format {
    let mut c = *f;
    if !f.device.is_null() {
        unsafe {
            let n = (f.device as *const u32).read_unaligned() as usize;
            c.device = CoTaskMemAlloc(n);
            if !c.device.is_null() {
                core::ptr::copy_nonoverlapping(f.device, c.device, n);
            }
        }
    }
    c
}

#[repr(C)]
struct EnumVtbl {
    query: extern "C" fn(usize, *const Iid, *mut usize) -> u32,
    add_ref: extern "C" fn(&Enum) -> u32,
    release: extern "C" fn(*mut Enum) -> u32,
    next: extern "C" fn(&mut Enum, u32, *mut Format, *mut u32) -> u32,
    skip: extern "C" fn(&mut Enum, u32) -> u32,
    reset: extern "C" fn(&mut Enum) -> u32,
    clone: extern "C" fn(&Enum, *mut *mut Enum) -> u32,
}

#[repr(C)]
pub struct Enum {
    vtbl: &'static EnumVtbl,
    refs: AtomicU32,
    list: Vec<Format>,
    at: usize,
}

static ENUM: EnumVtbl = EnumVtbl { query: e_query, add_ref: e_add_ref, release: e_release, next: e_next, skip: e_skip, reset: e_reset, clone: e_clone };

fn new_enum(list: Vec<Format>, at: usize) -> *mut Enum {
    Box::into_raw(Box::new(Enum { vtbl: &ENUM, refs: AtomicU32::new(1), list, at }))
}

extern "C" fn e_query(this: usize, iid: *const Iid, out: *mut usize) -> u32 {
    query(this, iid, IID_IENUMFORMATETC, out, || {
        e_add_ref(unsafe { &*(this as *const Enum) });
    })
}
extern "C" fn e_add_ref(this: &Enum) -> u32 {
    this.refs.fetch_add(1, Ordering::AcqRel) + 1
}
extern "C" fn e_release(this: *mut Enum) -> u32 {
    let n = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        let e = unsafe { Box::from_raw(this) };
        e.list.iter().for_each(|f| unsafe { CoTaskMemFree(f.device) });
    }
    n
}
extern "C" fn e_next(this: &mut Enum, n: u32, out: *mut Format, got: *mut u32) -> u32 {
    if out.is_null() || (got.is_null() && n != 1) {
        return E_INVALIDARG;
    }
    let k = (this.list.len() - this.at).min(n as usize);
    for i in 0..k {
        unsafe { out.add(i).write(copy(&this.list[this.at + i])) };
    }
    this.at += k;
    if !got.is_null() {
        unsafe { *got = k as u32 };
    }
    if k == n as usize { S_OK } else { S_FALSE }
}
extern "C" fn e_skip(this: &mut Enum, n: u32) -> u32 {
    let left = this.list.len() - this.at;
    this.at += left.min(n as usize);
    if left >= n as usize { S_OK } else { S_FALSE }
}
extern "C" fn e_reset(this: &mut Enum) -> u32 {
    this.at = 0;
    S_OK
}
extern "C" fn e_clone(this: &Enum, out: *mut *mut Enum) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = new_enum(this.list.iter().map(|f| copy(f)).collect(), this.at) };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateFormatEnumerator(n: u32, list: *const Format, out: *mut *mut Enum) -> u32 {
    if out.is_null() || (list.is_null() && n != 0) {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    let mut v = Vec::new();
    if v.try_reserve(n as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    v.extend((0..n as usize).map(|k| unsafe { copy(&*list.add(k)) }));
    unsafe { *out = new_enum(v, 0) };
    S_OK
}
