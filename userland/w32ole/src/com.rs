//! OLE32's basics: COM initialisation, in-process servers
//! (CoCreateInstance from HKCR\CLSID\{clsid}\InprocServer32), CoTaskMem
//! and IMalloc, GUIDs and their strings, the error info calls.

use crate::{alloc_zeroed, free, realloc, wstr, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CO_E_CLASSSTRING: u32 = 0x8004_01f3;
const CO_E_DLLNOTFOUND: u32 = 0x8004_01f8;
const CO_E_ERRORINDLL: u32 = 0x8004_01f9;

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

// ---- Activation: in-process servers registered under HKCR\CLSID ----

const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const KEY_READ: u32 = 0x2_0019;
const CLSCTX_INPROC: u32 = 0x1 | 0x2; // INPROC_SERVER, INPROC_HANDLER
const IID_ICLASSFACTORY: Guid =
    Guid { d1: 0x0000_0001, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };

// REGISTRY.DLL's calls are _System (the caller pops).
unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExW"]
    fn RegOpenKeyExW(key: u32, sub: *const u16, opt: u32, sam: u32, out: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegQueryValueExW"]
    fn RegQueryValueExW(key: u32, name: *const u16, res: u32, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryW"]
    fn LoadLibraryW(name: *const u16) -> u32;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: u32, name: *const u8) -> u32;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
}

/// The default value (a string) of HKCR\`path`, NUL-terminated.
fn class_value(path: &[u16]) -> Option<alloc::vec::Vec<u16>> {
    let mut z = alloc::vec::Vec::from(path);
    z.push(0);
    let mut key = 0;
    if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, z.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut buf = alloc::vec![0u16; 300];
    let mut n = (buf.len() * 2) as u32;
    let mut ty = 0;
    let r = unsafe { RegQueryValueExW(key, [0u16].as_ptr(), 0, &mut ty, buf.as_mut_ptr() as *mut u8, &mut n) };
    unsafe { RegCloseKey(key) };
    if r != 0 || !(ty == 1 || ty == 2) {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    if buf.is_empty() {
        return None;
    }
    if ty == 2 {
        // REG_EXPAND_SZ: %variables%.
        buf.push(0);
        let mut out = alloc::vec![0u16; 300];
        let m = unsafe { ExpandEnvironmentStringsW(buf.as_ptr(), out.as_mut_ptr(), 300) } as usize;
        if m == 0 || m > 300 {
            return None;
        }
        out.truncate(m - 1);
        buf = out;
    }
    // A quoted path loses its quotes.
    if buf.len() >= 2 && buf[0] == b'"' as u16 {
        buf.remove(0);
        if let Some(q) = buf.iter().position(|&c| c == b'"' as u16) {
            buf.truncate(q);
        }
    }
    buf.push(0);
    Some(buf)
}

fn class_key(g: &Guid, tail: &str) -> alloc::vec::Vec<u16> {
    let mut p: alloc::vec::Vec<u16> = "CLSID\\".encode_utf16().collect();
    p.extend_from_slice(&guid_string(g));
    p.extend(tail.encode_utf16());
    p
}

/// CoGetClassObject: an in-process server's class factory, from the DLL
/// that HKCR\CLSID\{clsid}\InprocServer32 names (LoadLibrary, then its
/// DllGetClassObject). The DLL stays loaded. Local and remote servers
/// (other processes) are not started: their classes are not registered.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetClassObject(clsid: *const Guid, ctx: u32, _info: u32, iid: *const Guid, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if clsid.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    if ctx & CLSCTX_INPROC == 0 {
        return REGDB_E_CLASSNOTREG;
    }
    let g = unsafe { &*clsid };
    let Some(path) = class_value(&class_key(g, "\\InprocServer32")) else {
        return REGDB_E_CLASSNOTREG;
    };
    let h = unsafe { LoadLibraryW(path.as_ptr()) };
    if h == 0 {
        return CO_E_DLLNOTFOUND;
    }
    let f = unsafe { GetProcAddress(h, c"DllGetClassObject".as_ptr() as *const u8) };
    if f == 0 {
        return CO_E_ERRORINDLL;
    }
    let f: unsafe extern "stdcall" fn(*const Guid, *const Guid, *mut u32) -> u32 = unsafe { core::mem::transmute(f) };
    unsafe { f(clsid, iid, out) }
}

/// CoCreateInstance: the class factory's CreateInstance.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateInstance(clsid: *const Guid, outer: u32, ctx: u32, iid: *const Guid, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let mut cf = 0u32;
    let r = unsafe { CoGetClassObject(clsid, ctx, 0, &IID_ICLASSFACTORY, &mut cf) };
    if r != S_OK {
        return r;
    }
    let r = unsafe {
        let vtbl = *(cf as *const *const u32);
        let create: unsafe extern "stdcall" fn(u32, u32, *const Guid, *mut u32) -> u32 = core::mem::transmute(*vtbl.add(3));
        create(cf, outer, iid, out)
    };
    unsafe { crate::release(cf) };
    r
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

/// CLSIDFromString: a GUID's string, else a ProgID (CLSIDFromProgID).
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

/// CLSIDFromProgID: HKCR\{progid}\CLSID, or a GUID's string.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CLSIDFromProgID(s: *const u16, out: *mut Guid) -> u32 {
    if out.is_null() || s.is_null() {
        return E_INVALIDARG;
    }
    let w = unsafe { wstr(s) };
    if w.first() == Some(&(b'{' as u16)) {
        return unsafe { CLSIDFromString(s, out) };
    }
    let mut p = alloc::vec::Vec::from(w);
    p.extend("\\CLSID".encode_utf16());
    match class_value(&p).and_then(|v| parse_guid(&v[..v.len() - 1])) {
        Some(g) => {
            unsafe { *out = g };
            S_OK
        }
        None => CO_E_CLASSSTRING,
    }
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

/// RegisterTypeLib: a server registering its type library (REGSVR32
/// MIDAS.DLL...). Type libraries are not kept here: it succeeds.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterTypeLib(_lib: u32, _path: u32, _help: u32) -> u32 {
    crate::S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnRegisterTypeLib(_guid: u32, _major: u32, _minor: u32, _lcid: u32, _kind: u32) -> u32 {
    crate::S_OK
}
