//! OLE32's basics: COM initialisation, in-process servers
//! (CoCreateInstance from HKCR\CLSID\{clsid}\InprocServer32), CoTaskMem
//! and IMalloc, GUIDs and their strings, the error info calls.

use crate::{alloc_zeroed, free, realloc, wstr, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, S_OK};

const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CO_E_CLASSSTRING: u32 = 0x8004_01f3;
const CO_E_DLLNOTFOUND: u32 = 0x8004_01f8;
const CO_E_ERRORINDLL: u32 = 0x8004_01f9;

/// OLEAUT32's self-registration (ACME setups call their 32AUTOLE's, which
/// is this DLL here): stdole's files are in place, and rs2 answers its
/// type library from the registry without an entry.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllRegisterServer() -> u32 {
    crate::msftw::write_stdole_files();
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllUnregisterServer() -> u32 {
    S_OK
}

/// OLEAUT32's version: 2.40, build 4275 (Office 2000's), as
/// MAKELONG(build, version). VBA 5 checks it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OaBuildVersion() -> u32 {
    40 << 16 | 4275
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoFreeUnusedLibraries() {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoFreeUnusedLibrariesEx(_delay: u32, _res: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoFreeAllLibraries() {}

/// CoInitializeSecurity: rs2's calls between processes have no
/// authentication to set up.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoInitializeSecurity(_sd: usize, _n: i32, _auth: usize, _res: usize, _level: u32, _imp: u32, _list: usize, _caps: u32, _res3: usize) -> u32 {
    crate::S_OK
}

static MESSAGE_FILTER: crate::Global<usize> = crate::Global::new(0);

/// CoRegisterMessageFilter: the apartment's IMessageFilter (kept and
/// handed back; calls between processes here never block on a busy
/// server, so it is not asked).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoRegisterMessageFilter(new: usize, old: *mut usize) -> u32 {
    if new != 0 {
        unsafe { crate::call_method(new, 1, &[]) };
    }
    let prev = MESSAGE_FILTER.with(|f| core::mem::replace(f, new));
    if !old.is_null() {
        unsafe { *old = prev };
    } else if prev != 0 {
        unsafe { crate::call_method(prev, 2, &[]) };
    }
    crate::S_OK
}

/// CoLoadLibrary: LoadLibrary (the auto-free flag only matters to
/// CoFreeUnusedLibraries, which keeps every library).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoLoadLibrary(name: *const u16, _auto_free: i32) -> usize {
    if name.is_null() {
        return 0;
    }
    unsafe { LoadLibraryW(name) }
}

/// CoFreeLibrary: FreeLibrary.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoFreeLibrary(h: usize) {
    unsafe { FreeLibrary(h) };
}

/// A number for this process (its id), unique while it runs.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoGetCurrentProcess() -> u32 {
    unsafe { crate::GetCurrentProcessId() }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoFileTimeNow(ft: *mut u64) -> u32 {
    if ft.is_null() {
        return crate::E_INVALIDARG;
    }
    unsafe { crate::GetSystemTimeAsFileTime(ft) };
    S_OK
}

// ---- OLE drag and drop: windows may register as drop targets (nothing
// is dropped on them yet); a drag ends at once, cancelled. ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterDragDrop(hwnd: u32, target: usize) -> u32 {
    if hwnd == 0 || target == 0 { crate::E_INVALIDARG } else { S_OK }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RevokeDragDrop(_hwnd: u32) -> u32 {
    S_OK
}

/// DRAGDROP_S_CANCEL, nothing done.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DoDragDrop(_data: usize, _source: usize, _ok: u32, effect: *mut u32) -> u32 {
    if !effect.is_null() {
        unsafe { effect.write(0) };
    }
    0x0004_0101
}

// ---- Activation: in-process servers registered under HKCR\CLSID ----

const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const KEY_READ: u32 = 0x2_0019;
const IID_ICLASSFACTORY: Guid =
    Guid { d1: 0x0000_0001, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };

// REGISTRY.DLL's calls are _System (the caller pops).
unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExW"]
    fn RegOpenKeyExW(key: u32, sub: *const u16, opt: u32, sam: u32, out: *mut usize) -> u32;
    #[link_name = "REGISTRY.RegQueryValueExW"]
    fn RegQueryValueExW(key: u32, name: *const u16, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryW"]
    fn LoadLibraryW(name: *const u16) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
}

/// The default value (a string) of HKCR\`path`, NUL-terminated.
pub fn class_value(path: &[u16]) -> Option<alloc::vec::Vec<u16>> {
    let mut z = alloc::vec::Vec::from(path);
    z.push(0);
    let mut key = 0;
    if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, z.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut buf = alloc::vec![0u16; 300];
    let mut n = (buf.len() * 2) as u32;
    let mut ty = 0;
    let r = unsafe { RegQueryValueExW(key as u32, [0u16].as_ptr(), 0, &mut ty, buf.as_mut_ptr() as *mut u8, &mut n) };
    unsafe { RegCloseKey(key as u32) };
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

pub fn class_key(g: &Guid, tail: &str) -> alloc::vec::Vec<u16> {
    let mut p: alloc::vec::Vec<u16> = "CLSID\\".encode_utf16().collect();
    p.extend_from_slice(&guid_string(g));
    p.extend(tail.encode_utf16());
    p
}

/// Whether a class's ThreadingModel is Free: its objects live in the
/// multi-threaded apartment, whoever makes them.
fn free_threaded(g: &Guid) -> bool {
    crate::sxs::model(g)
        .or_else(|| crate::typelib::reg_get(&class_key(g, "\\InprocServer32"), "ThreadingModel").map(|s| alloc::string::String::from_utf16_lossy(&s)))
        .is_some_and(|m| m.trim_end_matches('\0').eq_ignore_ascii_case("free"))
}

/// The sound devices' class, of Windows' own MMDEVAPI (W32MM), which
/// no installer registers.
const CLSID_MMDEVICEENUMERATOR: Guid = Guid { d1: 0xbcde_0395, d2: 0xe52f, d3: 0x467c, d4: [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e] };

/// CoGetClassObject: a class object registered in this process
/// (CoRegisterClassObject); an in-process server's, from the DLL that
/// HKCR\CLSID\{clsid}\InprocServer32 names (LoadLibrary, then its
/// DllGetClassObject; the DLL stays loaded), made in the multi-threaded
/// apartment if its threading model is Free; a local server's, another
/// process's (rpc.rs: registered there, or its program started).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetClassObject(clsid: *const Guid, ctx: u32, _info: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if clsid.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { &*clsid };
    if let Some(cf) = crate::rpc::local_class(g, ctx) {
        return unsafe { crate::call_method(cf, 0, &[iid as usize, out as usize]) };
    }
    let mut r = REGDB_E_CLASSNOTREG;
    if crate::rpc::wants_inproc(ctx) {
        if let Some(cf) = crate::urlsec::class(g) {
            return unsafe { crate::call_method(cf, 0, &[iid as usize, out as usize]) };
        }
        let builtin = || (*g == CLSID_MMDEVICEENUMERATOR).then(|| "MMDEVAPI.DLL\0".encode_utf16().collect());
        if let Some(path) = crate::sxs::class(g).or_else(|| class_value(&class_key(g, "\\InprocServer32"))).or_else(builtin) {
            let h = unsafe { LoadLibraryW(path.as_ptr()) };
            if h == 0 {
                r = CO_E_DLLNOTFOUND;
            } else {
                let f = unsafe { GetProcAddress(h, c"DllGetClassObject".as_ptr() as *const u8) };
                if f == 0 {
                    r = CO_E_ERRORINDLL;
                } else {
                    r = if free_threaded(g) && crate::context::sta().is_some() {
                        unsafe { crate::inproc::class_in_mta(f, clsid, iid, out) }
                    } else {
                        let f: unsafe extern "stdcall" fn(*const Guid, *const Guid, *mut usize) -> u32 = unsafe { core::mem::transmute(f) };
                        unsafe { f(clsid, iid, out) }
                    };
                    if r == S_OK {
                        return r;
                    }
                }
            }
        }
    }
    if crate::rpc::wants_local(ctx) {
        match crate::rpc::server_class(g, unsafe { &*iid }) {
            Ok(p) => {
                unsafe { *out = p };
                return S_OK;
            }
            Err(e) if e != REGDB_E_CLASSNOTREG || r == REGDB_E_CLASSNOTREG => r = e,
            Err(_) => {}
        }
    }
    if crate::tracing() {
        crate::trace(format_args!("CoGetClassObject {} ctx {ctx:#x}: {r:#x}", alloc::string::String::from_utf16_lossy(&guid_string(g))));
    }
    r
}

/// CoCreateInstance: the class factory's CreateInstance.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateInstance(clsid: *const Guid, outer: usize, ctx: u32, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let mut cf = 0usize;
    let r = unsafe { CoGetClassObject(clsid, ctx, 0, &IID_ICLASSFACTORY, &mut cf) };
    let r = if r != S_OK {
        r
    } else {
        let r = unsafe { crate::call_method(cf, 3, &[outer, iid as usize, out as usize]) };
        unsafe { crate::release(cf) };
        r
    };
    if r != S_OK && crate::tracing() && !clsid.is_null() {
        crate::trace(format_args!("CoCreateInstance {} ctx {ctx:#x}: {r:#x}", alloc::string::String::from_utf16_lossy(&guid_string(unsafe { &*clsid }))));
    }
    r
}

/// CoCreateInstanceEx: the object, then each MULTI_QI's interface.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoCreateInstanceEx(clsid: *const Guid, outer: usize, ctx: u32, _server: usize, n: u32, mqi: *mut usize) -> u32 {
    if n == 0 || mqi.is_null() {
        return E_INVALIDARG;
    }
    let mut unk = 0usize;
    let r = unsafe { CoCreateInstance(clsid, outer, ctx, &IID_IUNKNOWN, &mut unk) };
    let mut got = 0;
    for i in 0..n as usize {
        // MULTI_QI: the IID, the interface, the HRESULT.
        let q = unsafe { mqi.add(3 * i) };
        unsafe {
            *q.add(1) = 0;
            if r != S_OK {
                *(q.add(2) as *mut u32) = r;
                continue;
            }
            let hr = crate::call_method(unk, 0, &[*q, q.add(1) as usize]);
            *(q.add(2) as *mut u32) = hr;
            got += (hr == S_OK) as u32;
        }
    }
    if r != S_OK {
        return r;
    }
    unsafe { crate::release(unk) };
    if got == n { S_OK } else if got > 0 { 0x0004_0012 } else { 0x8000_4002 } // CO_S_NOTALLINTERFACES, E_NOINTERFACE
}

/// CoDisconnectObject: other processes' references to the object are
/// dead.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoDisconnectObject(unk: usize, _res: u32) -> u32 {
    if unk != 0 {
        unsafe { crate::stub::disconnect(unk) };
    }
    S_OK
}

/// CoLockObjectExternal: a reference the object keeps while locked.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoLockObjectExternal(unk: usize, lock: i32, last: i32) -> u32 {
    if unk == 0 {
        return E_INVALIDARG;
    }
    if crate::tracing() {
        crate::trace(format_args!("CoLockObjectExternal {unk:#x} {lock} {last}"));
    }
    unsafe {
        if lock != 0 {
            crate::add_ref(unk);
            crate::stub::connection(unk, true, true);
        } else {
            crate::stub::connection(unk, false, last != 0);
            crate::release(unk);
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoIsHandlerConnected(_unk: usize) -> i32 {
    1
}

// ---- Task memory ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemAlloc(n: usize) -> *mut u8 {
    alloc_zeroed(n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemRealloc(p: *mut u8, n: usize) -> *mut u8 {
    realloc(p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoTaskMemFree(p: *mut u8) {
    free(p)
}

// The task allocator, an IMalloc whose methods are CoTaskMem*'s.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2MallocQuery(this: usize, _iid: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    // IUnknown or IMalloc: the only interfaces it has.
    unsafe { *out = this };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocAddRef(_this: usize) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocAlloc(_this: usize, n: usize) -> *mut u8 {
    alloc_zeroed(n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocRealloc(_this: usize, p: *mut u8, n: usize) -> *mut u8 {
    realloc(p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocFree(_this: usize, p: *mut u8) {
    free(p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocGetSize(_this: usize, p: *mut u8) -> usize {
    if p.is_null() { usize::MAX } else { unsafe { crate::LocalSize(p as usize) } }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocDidAlloc(_this: usize, p: *mut u8) -> i32 {
    if p.is_null() { -1 } else { 1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MallocHeapMinimize(_this: usize) {}

// Its methods are exported so that they get the stack-aligning thunks
// (programs call them with a 4-byte aligned stack); the table holds the
// thunks.
#[cfg(target_arch = "x86")]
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

#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocQuery, Rs2MallocQuery, 3);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocAddRef, Rs2MallocAddRef, 1);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocAlloc, Rs2MallocAlloc, 2);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocRealloc, Rs2MallocRealloc, 3);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocFree, Rs2MallocFree, 2);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocGetSize, Rs2MallocGetSize, 2);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocDidAlloc, Rs2MallocDidAlloc, 2);
#[cfg(target_arch = "x86_64")]
crate::thunk!(__w32t_Rs2MallocHeapMinimize, Rs2MallocHeapMinimize, 1);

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
pub unsafe extern "stdcall" fn CoGetMalloc(_ctx: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = &MALLOC as *const Malloc as usize };
    S_OK
}

// ---- GUIDs ----

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Guid {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

impl Guid {
    pub const NULL: Guid = Guid { d1: 0, d2: 0, d3: 0, d4: [0; 8] };

    /// An OLE GUID: {d1-0000-0000-C000-000000000046}.
    pub const fn ole(d1: u32) -> Guid {
        Guid { d1, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] }
    }

    pub fn from_bytes(b: &[u8]) -> Guid {
        let mut d4 = [0u8; 8];
        d4.copy_from_slice(&b[8..16]);
        Guid {
            d1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            d2: u16::from_le_bytes([b[4], b[5]]),
            d3: u16::from_le_bytes([b[6], b[7]]),
            d4,
        }
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&self.d1.to_le_bytes());
        b[4..6].copy_from_slice(&self.d2.to_le_bytes());
        b[6..8].copy_from_slice(&self.d3.to_le_bytes());
        b[8..16].copy_from_slice(&self.d4);
        b
    }
}

pub const IID_IUNKNOWN: Guid = Guid::ole(0);
pub const IID_IDISPATCH: Guid = Guid::ole(0x0002_0400);
pub const IID_ITYPEINFO: Guid = Guid::ole(0x0002_0401);
pub const IID_ITYPELIB: Guid = Guid::ole(0x0002_0402);
pub const IID_IENUMVARIANT: Guid = Guid::ole(0x0002_0404);
pub const IID_ICREATEERRORINFO: Guid =
    Guid { d1: 0x22f0_3340, d2: 0x547d, d3: 0x101b, d4: [0x8e, 0x65, 0x08, 0x00, 0x2b, 0x2b, 0xd1, 0x19] };
pub const IID_ITYPEINFO2: Guid = Guid::ole(0x0002_0412);
pub const IID_ITYPELIB2: Guid = Guid::ole(0x0002_0411);
pub const IID_IERRORINFO: Guid =
    Guid { d1: 0x1cf2_b120, d2: 0x547d, d3: 0x101b, d4: [0x8e, 0x65, 0x08, 0x00, 0x2b, 0x2b, 0xd1, 0x19] };
pub const IID_ISUPPORTERRORINFO: Guid =
    Guid { d1: 0xdf0b_3d60, d2: 0x548f, d3: 0x101b, d4: [0x8e, 0x65, 0x08, 0x00, 0x2b, 0x2b, 0xd1, 0x19] };
pub const IID_ICLASSFACTORY_: Guid = Guid::ole(0x0000_0001);
/// stdole2.tlb's library.
pub const LIBID_STDOLE: Guid = Guid::ole(0x0002_0430);
/// The type library marshaler (PSOAInterface), and PSDispatch.
pub const CLSID_PSOAINTERFACE: Guid = Guid::ole(0x0002_0424);
pub const CLSID_PSDISPATCH: Guid = Guid::ole(0x0002_0420);

/// "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}", 38 characters.
pub fn guid_string(g: &Guid) -> [u16; 38] {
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

pub fn parse_guid(s: &[u16]) -> Option<Guid> {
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
        // (Word gives MSGraph.Chart.8.)
        None if w[0] != b'{' as u16 => unsafe { CLSIDFromProgID(s, out) },
        None => CO_E_CLASSSTRING,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IIDFromString(s: *const u16, out: *mut Guid) -> u32 {
    let w = unsafe { wstr(s) };
    if !w.is_empty() && w[0] != b'{' as u16 {
        return E_INVALIDARG;
    }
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

/// CLSIDFromProgIDEx: CLSIDFromProgID (what a class store could install
/// is not looked for).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CLSIDFromProgIDEx(s: *const u16, out: *mut Guid) -> u32 {
    unsafe { CLSIDFromProgID(s, out) }
}

/// ProgIDFromCLSID: HKCR\CLSID\{...}\ProgID.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ProgIDFromCLSID(g: *const Guid, out: *mut *mut u16) -> u32 {
    if g.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    let mut k: alloc::vec::Vec<u16> = "CLSID\\".encode_utf16().collect();
    k.extend_from_slice(&guid_string(unsafe { &*g }));
    k.extend("\\ProgID".encode_utf16());
    let Some(mut v) = crate::typelib::reg_get(&k, "").filter(|v| !v.is_empty()) else { return REGDB_E_CLASSNOTREG };
    v.push(0);
    let p = CoTaskMemAlloc(v.len() * 2) as *mut u16;
    if p.is_null() {
        return crate::E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), p, v.len());
        *out = p;
    }
    S_OK
}

/// CoTreatAsClass(old, new): HKCR\CLSID\{old}\TreatAs (CLSID_NULL or
/// the class itself: none).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoTreatAsClass(old: *const Guid, new: *const Guid) -> u32 {
    if old.is_null() || new.is_null() {
        return E_INVALIDARG;
    }
    let (o, n) = unsafe { (*old, *new) };
    let k = alloc::string::String::from_utf16_lossy(&guid_string(&o));
    let v = if n == o { alloc::vec::Vec::new() } else { guid_string(&n).to_vec() };
    if crate::typelib::reg_set(&alloc::format!("CLSID\\{k}\\TreatAs"), "", &v) { S_OK } else { 0x8004_0151 }
}

/// CoGetTreatAsClass(clsid, pclsidNew): the class CoTreatAsClass named;
/// S_FALSE and the class itself when none.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetTreatAsClass(old: *const Guid, new: *mut Guid) -> u32 {
    if old.is_null() || new.is_null() {
        return E_INVALIDARG;
    }
    let o = unsafe { *old };
    let k = alloc::string::String::from_utf16_lossy(&guid_string(&o));
    let k: alloc::vec::Vec<u16> = alloc::format!("CLSID\\{k}\\TreatAs").encode_utf16().collect();
    let found = class_value(&k).and_then(|v| parse_guid(&v[..v.len() - 1]));
    unsafe { *new = found.unwrap_or(o) };
    if found.is_some() { S_OK } else { crate::S_FALSE }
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

/// CoBuildVersion: COM's major (23) and minor (700) build numbers, as
/// Windows gives them. MAPI (omint.dll) checks them before starting.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoBuildVersion() -> u32 {
    (23 << 16) | 700
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleBuildVersion() -> u32 {
    (23 << 16) | 700
}

/// IStream::Read (vtable slot 3) or Write (slot 4) of four bytes.
unsafe fn stream_io(stm: usize, slot: usize, p: *mut u8) -> u32 {
    if stm == 0 {
        return crate::E_INVALIDARG;
    }
    unsafe {
        let vtbl = *(stm as *const *const usize);
        let f: unsafe extern "stdcall" fn(usize, *mut u8, u32, *mut u32) -> u32 = core::mem::transmute(*vtbl.add(slot));
        let mut n = 0u32;
        let hr = f(stm, p, 4, &mut n);
        if hr as i32 >= 0 && n != 4 { 0x8003_001E } else { hr } // STG_E_READFAULT
    }
}

/// CoMarshalHresult and CoUnmarshalHresult: the HRESULT's four bytes.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoMarshalHresult(stm: usize, hr: u32) -> u32 {
    let mut v = hr.to_le_bytes();
    unsafe { stream_io(stm, 4, v.as_mut_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoUnmarshalHresult(stm: usize, out: *mut u32) -> u32 {
    if out.is_null() {
        return crate::E_INVALIDARG;
    }
    let mut v = [0u8; 4];
    let r = unsafe { stream_io(stm, 3, v.as_mut_ptr()) };
    if r as i32 >= 0 {
        unsafe { *out = u32::from_le_bytes(v) };
    }
    r
}

// ---- Security between apartments: there is none ----

static PROXY_CLASSES: crate::Global<alloc::vec::Vec<([u32; 4], [u32; 4])>> = crate::Global::new(alloc::vec::Vec::new());

/// An interface's proxy class as this process registered it.
pub fn own_proxy_class(iid: &Guid) -> Option<Guid> {
    let i = unsafe { (iid as *const Guid as *const [u32; 4]).read_unaligned() };
    let c = PROXY_CLASSES.with(|v| v.iter().find(|e| e.0 == i).map(|e| e.1))?;
    Some(unsafe { (&raw const c as *const Guid).read_unaligned() })
}

/// CoRegisterPSClsid: this process's proxy class of an interface.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoRegisterPSClsid(iid: *const [u32; 4], class: *const [u32; 4]) -> u32 {
    if iid.is_null() || class.is_null() {
        return crate::E_INVALIDARG;
    }
    let (i, c) = unsafe { (iid.read_unaligned(), class.read_unaligned()) };
    PROXY_CLASSES.with(|v| {
        v.retain(|e| e.0 != i);
        v.push((i, c));
    });
    crate::S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoSetProxyBlanket(_p: usize, _authn: u32, _authz: u32, _name: usize, _level: u32, _imp: u32, _id: usize, _caps: u32) -> u32 {
    crate::S_OK
}

/// What every call has: no authentication, the caller is impersonated.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoQueryProxyBlanket(_p: usize, authn: *mut u32, authz: *mut u32, name: *mut usize, level: *mut u32, imp: *mut u32, id: *mut usize, caps: *mut u32) -> u32 {
    for p in [name, id] {
        if !p.is_null() {
            unsafe { p.write_unaligned(0) };
        }
    }
    for (p, v) in [(authn, 10), (authz, 0), (level, 2), (imp, 3), (caps, 0)] {
        if !p.is_null() {
            unsafe { p.write_unaligned(v) };
        }
    }
    crate::S_OK
}

/// The caller is the same user.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CoImpersonateClient() -> u32 {
    crate::S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoRevertToSelf() -> u32 {
    crate::S_OK
}

/// CoGetCallerTID: S_FALSE, the caller is of another process (or none).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CoGetCallerTID(o: *mut u32) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    1
}
