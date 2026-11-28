//! OLE32's basics: COM initialisation (no class is registered, so
//! CoCreateInstance fails as on a Windows without the class), CoTaskMem
//! and IMalloc, GUIDs and their strings, the error info calls.

use crate::{alloc_zeroed, free, realloc, wstr, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CO_E_CLASSSTRING: u32 = 0x8004_01f3;

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInitialize(_res: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInitializeEx(_res: u32, _model: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoUninitialize() {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleInitialize(_res: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleUninitialize() {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoFreeUnusedLibraries() {}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateInstance(_clsid: u32, _outer: u32, _ctx: u32, _iid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    REGDB_E_CLASSNOTREG
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetClassObject(_clsid: u32, _ctx: u32, _info: u32, _iid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    REGDB_E_CLASSNOTREG
}

// ---- Task memory ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemAlloc(n: u32) -> *mut u8 {
    alloc_zeroed(n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemRealloc(p: *mut u8, n: u32) -> *mut u8 {
    realloc(p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemFree(p: *mut u8) {
    free(p)
}

// The task allocator, an IMalloc whose methods are CoTaskMem*'s.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2MallocQuery(this: u32, _iid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    // IUnknown or IMalloc: the only interfaces it has.
    unsafe { *out = this };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocAddRef(_this: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocAlloc(_this: u32, n: u32) -> *mut u8 {
    alloc_zeroed(n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocRealloc(_this: u32, p: *mut u8, n: u32) -> *mut u8 {
    realloc(p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocFree(_this: u32, p: *mut u8) {
    free(p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocGetSize(_this: u32, p: *mut u8) -> u32 {
    if p.is_null() { u32::MAX } else { unsafe { crate::LocalSize(p as u32) } }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocDidAlloc(_this: u32, p: *mut u8) -> i32 {
    if p.is_null() { -1 } else { 1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocHeapMinimize(_this: u32) {}

// Its methods are exported so that they get the stack-aligning thunks
// (programs call them with a 4-byte aligned stack); the table holds the
// thunks.
unsafe extern "C" {
    fn __w32t_Rs2MallocQuery();
    fn __w32t_Rs2MallocAddRef();
    fn __w32t_Rs2MallocAlloc();
    fn __w32t_Rs2MallocRealloc();
    fn __w32t_Rs2MallocFree();
    fn __w32t_Rs2MallocGetSize();
    fn __w32t_Rs2MallocDidAlloc();
    fn __w32t_Rs2MallocHeapMinimize();
}

#[repr(C)]
struct MallocVtbl([unsafe extern "C" fn(); 9]);

static MALLOC_VTBL: MallocVtbl = MallocVtbl([
    __w32t_Rs2MallocQuery,
    __w32t_Rs2MallocAddRef,
    __w32t_Rs2MallocAddRef,
    __w32t_Rs2MallocAlloc,
    __w32t_Rs2MallocRealloc,
    __w32t_Rs2MallocFree,
    __w32t_Rs2MallocGetSize,
    __w32t_Rs2MallocDidAlloc,
    __w32t_Rs2MallocHeapMinimize,
]);

#[repr(C)]
struct Malloc(&'static MallocVtbl);

static MALLOC: Malloc = Malloc(&MALLOC_VTBL);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetMalloc(_ctx: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = &MALLOC as *const Malloc as u32 };
    S_OK
}

// ---- GUIDs ----

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

/// "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}", 38 characters.
fn guid_string(g: &Guid) -> [u16; 38] {
    let s = alloc::format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    );
    let mut out = [0u16; 38];
    for (o, b) in out.iter_mut().zip(s.bytes()) {
        *o = b as u16;
    }
    out
}

fn parse_guid(s: &[u16]) -> Option<Guid> {
    if s.len() != 38 || s[0] != b'{' as u16 || s[37] != b'}' as u16 {
        return None;
    }
    let hex = |from: usize, n: usize| -> Option<u64> {
        let mut v = 0u64;
        for &c in &s[from..from + n] {
            v = v << 4 | (char::from_u32(c as u32)?.to_digit(16)? as u64);
        }
        Some(v)
    };
    for &i in &[9usize, 14, 19, 24] {
        if s[i] != b'-' as u16 {
            return None;
        }
    }
    let mut d4 = [0u8; 8];
    d4[0] = hex(20, 2)? as u8;
    d4[1] = hex(22, 2)? as u8;
    for (i, d) in d4[2..].iter_mut().enumerate() {
        *d = hex(25 + 2 * i, 2)? as u8;
    }
    Some(Guid { d1: hex(1, 8)? as u32, d2: hex(10, 4)? as u16, d3: hex(15, 4)? as u16, d4 })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StringFromGUID2(g: *const Guid, buf: *mut u16, cch: i32) -> i32 {
    if g.is_null() || buf.is_null() || cch < 39 {
        return 0;
    }
    let s = guid_string(unsafe { &*g });
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, 38);
        *buf.add(38) = 0;
    }
    39
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StringFromCLSID(g: *const Guid, out: *mut *mut u16) -> u32 {
    if g.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let p = alloc_zeroed(39 * 2) as *mut u16;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        StringFromGUID2(g, p, 39);
        *out = p;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StringFromIID(g: *const Guid, out: *mut *mut u16) -> u32 {
    unsafe { StringFromCLSID(g, out) }
}

/// CLSIDFromString: a GUID's string (ProgIDs are not looked up: no class
/// is registered).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CLSIDFromString(s: *const u16, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = unsafe { wstr(s) };
    if w.is_empty() {
        unsafe { *out = Guid { d1: 0, d2: 0, d3: 0, d4: [0; 8] } };
        return S_OK;
    }
    match parse_guid(w) {
        Some(g) => {
            unsafe { *out = g };
            S_OK
        }
        None => CO_E_CLASSSTRING,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IIDFromString(s: *const u16, out: *mut Guid) -> u32 {
    match unsafe { CLSIDFromString(s, out) } {
        CO_E_CLASSSTRING => E_INVALIDARG,
        r => r,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CLSIDFromProgID(_s: *const u16, _out: *mut Guid) -> u32 {
    CO_E_CLASSSTRING
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ProgIDFromCLSID(_g: *const Guid, out: *mut *mut u16) -> u32 {
    if !out.is_null() {
        unsafe { *out = core::ptr::null_mut() };
    }
    REGDB_E_CLASSNOTREG
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsEqualGUID(a: *const Guid, b: *const Guid) -> i32 {
    (!a.is_null() && !b.is_null() && unsafe { *a == *b }) as i32
}

/// A version 4 (random) GUID: RANDOM$, else the time stamp counter.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateGuid(out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut b = [0u8; 16];
    let mut hf = 0;
    let mut action = 0;
    let mut got = 0;
    if unsafe { os2::DosOpen(b"RANDOM$\0".as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) } == 0 {
        unsafe {
            os2::DosRead(hf, b.as_mut_ptr(), 16, &mut got);
            os2::DosClose(hf);
        }
    }
    if got < 16 {
        static COUNTER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x9e37_79b9);
        for c in b.chunks_mut(8) {
            let (lo, hi): (u32, u32);
            unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
            let k = COUNTER.fetch_add(0x6d2b_79f5, core::sync::atomic::Ordering::Relaxed);
            let x = ((hi as u64) << 32 | lo as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (k as u64).rotate_left(29);
            c.copy_from_slice(&x.to_le_bytes());
        }
    }
    b[7] = (b[7] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    unsafe {
        *out = Guid {
            d1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            d2: u16::from_le_bytes([b[4], b[5]]),
            d3: u16::from_le_bytes([b[6], b[7]]),
            d4: [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
        };
    }
    S_OK
}

// ---- Error info (OLEAUT32) ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetErrorInfo(_res: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    S_FALSE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetErrorInfo(_res: u32, _info: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateErrorInfo(out: *mut u32) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}
