//! COM plumbing: thunks for the vtables, calls of other objects' methods,
//! wide strings and monikers (W32OLE's).

use alloc::vec::Vec;

pub type Fp = unsafe extern "C" fn();

#[repr(C)]
pub struct Vtbl<const N: usize>(pub [Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

/// `com_thunks! { thunk => rust_fn, argument_bytes; ... }`: a vtable's
/// entries. Windows programs call with the stack 4-byte aligned and Rust
/// code wants 16: each thunk realigns it, copies the arguments (`this`
/// included), calls the Rust function (cdecl) and returns as stdcall.
#[cfg(target_arch = "x86")]
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)),
                concat!(stringify!($t), ":"),
                "push ebp",
                "mov ebp, esp",
                "push esi",
                "push edi",
                "sub esp, {n}",
                "and esp, -16",
                "lea esi, [ebp+8]",
                "mov edi, esp",
                "mov ecx, {w}",
                "cld",
                "rep movsd",
                "call {f}",
                "lea esp, [ebp-8]",
                "pop edi",
                "pop esi",
                "pop ebp",
                "ret {n}",
                f = sym $f,
                n = const $n,
                w = const ($n / 4),
            );
        )*
        unsafe extern "C" {
            $( pub fn $t(); )*
        }
    };
}

/// In Win64 a function can be called as it is; the thunk is its other name.
/// (`$n` counts the 32-bit stack's bytes.)
#[cfg(target_arch = "x86_64")]
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)),
                concat!(stringify!($t), ":"),
                "jmp {f}",
                f = sym $f,
            );
        )*
        unsafe extern "C" {
            $( pub fn $t(); )*
        }
    };
}

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_POINTER: u32 = 0x8000_4003;
pub const E_FAIL: u32 = 0x8000_4005;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const MK_E_UNAVAILABLE: u32 = 0x8004_01E3;
pub const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
pub const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;
pub const CO_E_ALREADYINITIALIZED: u32 = 0x8004_01F1;

pub fn failed(r: u32) -> bool {
    r & 0x8000_0000 != 0
}

pub type Guid = [u8; 16];

pub const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]]
}

/// hlink.h's GUIDs (and urlmon.h's), 79EAC9xx-BAF9-11CE-8C82-00AA004BA90B.
pub const fn hl(d1: u32) -> Guid {
    guid(0x79EA_C900 | d1, 0xBAF9, 0x11CE, [0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B])
}

pub const fn ole(d1: u32) -> Guid {
    guid(d1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

pub const IID_IUNKNOWN: Guid = ole(0);
pub const IID_ICLASSFACTORY: Guid = ole(1);
pub const IID_IPERSISTSTREAM: Guid = ole(0x109);
pub const IID_IPERSIST: Guid = ole(0x10C);
pub const IID_IHLINK: Guid = hl(0xC3);
pub const IID_IHLINKTARGET: Guid = hl(0xC4);
pub const IID_IENUMHLITEM: Guid = hl(0xC6);
pub const IID_IHLINKBROWSECONTEXT: Guid = hl(0xC7);
pub const CLSID_STDHLINK: Guid = hl(0xD0);
pub const CLSID_STDHLINKBROWSECONTEXT: Guid = hl(0xD1);
pub const CLSID_URLMONIKER: Guid = hl(0xE0);
pub const CLSID_FILEMONIKER: Guid = ole(0x303);

unsafe extern "stdcall" {
    #[link_name = "W32OLE.CoTaskMemAlloc"]
    fn CoTaskMemAlloc(n: usize) -> *mut u8;
    #[link_name = "W32OLE.CoTaskMemFree"]
    fn CoTaskMemFree(p: usize);
    #[link_name = "W32OLE.CreateBindCtx"]
    fn CreateBindCtx(reserved: usize, o: *mut usize) -> u32;
    #[link_name = "W32OLE.CreateFileMoniker"]
    fn CreateFileMoniker(path: *const u16, o: *mut usize) -> u32;
    #[link_name = "W32OLE.CreateURLMoniker"]
    fn CreateURLMoniker(ctx: usize, url: *const u16, o: *mut usize) -> u32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
}

/// Whether HLINK's calls are traced (SET W32OLE=1, as W32OLE's).
pub fn tracing() -> bool {
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(b"W32OLE\0".as_ptr(), &mut p) } == 0;
        ON.store(on as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

pub fn trace(a: core::fmt::Arguments) {
    let mut s = alloc::format!("hlink: {a}");
    s.push('\0');
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

// ---- Other objects ----

/// Method `slot` of a COM object with `args` (`obj` goes first); EAX.
pub fn call(obj: usize, slot: usize, args: &[usize]) -> u32 {
    use core::mem::transmute as t;
    unsafe {
        let f = *(*(obj as *const *const usize)).add(slot);
        let a = |i: usize| args[i];
        type S<A> = A;
        match args.len() {
            0 => t::<_, S<extern "stdcall" fn(usize) -> u32>>(f)(obj),
            1 => t::<_, S<extern "stdcall" fn(usize, usize) -> u32>>(f)(obj, a(0)),
            2 => t::<_, S<extern "stdcall" fn(usize, usize, usize) -> u32>>(f)(obj, a(0), a(1)),
            3 => t::<_, S<extern "stdcall" fn(usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2)),
            4 => t::<_, S<extern "stdcall" fn(usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3)),
            5 => t::<_, S<extern "stdcall" fn(usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4)),
            _ => t::<_, S<extern "stdcall" fn(usize, usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4), a(5)),
        }
    }
}

pub fn add_ref(o: usize) {
    if o != 0 {
        call(o, 1, &[]);
    }
}

pub fn release(o: usize) {
    if o != 0 {
        call(o, 2, &[]);
    }
}

pub fn query(o: usize, iid: &Guid) -> Option<usize> {
    if o == 0 {
        return None;
    }
    let mut v = 0usize;
    let r = call(o, 0, &[iid as *const Guid as usize, &mut v as *mut usize as usize]);
    (!failed(r) && v != 0).then_some(v)
}

/// A reference held: AddRef'd when cloned or taken, released when dropped.
pub struct Ref(usize);

impl Ref {
    /// One of the caller's, AddRef'd (null: none).
    pub fn of(o: usize) -> Option<Ref> {
        (o != 0).then(|| {
            add_ref(o);
            Ref(o)
        })
    }
    /// One handed over.
    pub fn take(o: usize) -> Option<Ref> {
        (o != 0).then_some(Ref(o))
    }
    pub fn get(&self) -> usize {
        self.0
    }
    /// The reference to hand out.
    pub fn give(self) -> usize {
        let o = self.0;
        core::mem::forget(self);
        o
    }
}

impl Clone for Ref {
    fn clone(&self) -> Ref {
        add_ref(self.0);
        Ref(self.0)
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        release(self.0);
    }
}

/// `o`'s value for an out parameter: a reference of the caller's, or 0.
pub fn give(o: &Option<Ref>) -> usize {
    o.clone().map_or(0, Ref::give)
}

// ---- Strings ----

pub type Wide = Vec<u16>;

pub fn wide(p: usize) -> Option<Wide> {
    if p == 0 {
        return None;
    }
    let p = p as *const u16;
    let mut n = 0;
    while unsafe { p.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    Some((0..n).map(|i| unsafe { p.add(i).read_unaligned() }).collect())
}

/// `wide`, with an empty string none.
pub fn wide_some(p: usize) -> Option<Wide> {
    wide(p).filter(|s| !s.is_empty())
}

pub fn wz(s: &[u16]) -> Wide {
    let mut v = s.to_vec();
    v.push(0);
    v
}

pub fn show(s: &Option<Wide>) -> alloc::string::String {
    s.as_ref().map_or_else(|| "-".into(), |s| alloc::string::String::from_utf16_lossy(s))
}

/// A string in the task allocator (none: null).
pub fn task_str(s: Option<&[u16]>) -> usize {
    let Some(s) = s else { return 0 };
    let p = unsafe { CoTaskMemAlloc(2 * (s.len() + 1)) } as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            *p.add(s.len()) = 0;
        }
    }
    p as usize
}

pub fn task_free(p: usize) {
    if p != 0 {
        unsafe { CoTaskMemFree(p) };
    }
}

/// Write an out parameter, if there is one.
pub fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

// ---- Monikers ----

pub fn bind_ctx() -> Option<Ref> {
    let mut o = 0;
    unsafe { CreateBindCtx(0, &mut o) };
    Ref::take(o)
}

const MK_GETDISPLAYNAME: usize = 20;
const MK_GETCLASSID: usize = 3;

/// A moniker's display name.
pub fn name_of(mk: usize) -> Option<Wide> {
    if mk == 0 {
        return None;
    }
    let bc = bind_ctx()?;
    let mut p = 0usize;
    let r = call(mk, MK_GETDISPLAYNAME, &[bc.get(), 0, &mut p as *mut usize as usize]);
    if failed(r) {
        return None;
    }
    let s = wide(p);
    task_free(p);
    s
}

pub fn class_of(mk: usize) -> Guid {
    let mut g = [0u8; 16];
    call(mk, MK_GETCLASSID, &[g.as_mut_ptr() as usize]);
    g
}

fn scheme_len(s: &[u16]) -> Option<usize> {
    let n = s.iter().position(|&c| c == b':' as u16)?;
    (n >= 2 && s[..n].iter().all(|&c| c < 128 && (c as u8).is_ascii_alphanumeric())).then_some(n)
}

/// The moniker of a target's name: a URL's, or a file's ("file:" too).
pub fn moniker_of(s: &[u16]) -> Option<Ref> {
    let mut s = s;
    let mut url = false;
    if let Some(n) = scheme_len(s) {
        if n == 4 && s[..4].iter().zip(b"file").all(|(&c, &f)| (c as u8).to_ascii_lowercase() == f) {
            s = &s[5..];
            // file:///C:/X and file:C:\X are C:\X; file://SERVER/X \\SERVER\X.
            if s.len() > 3 && s[..3].iter().all(|&c| c == b'/' as u16) {
                s = &s[3..];
            }
        } else {
            url = true;
        }
    }
    let mut o = 0;
    unsafe {
        if url {
            CreateURLMoniker(0, wz(s).as_ptr(), &mut o);
        } else {
            let p: Wide = s.iter().map(|&c| if c == b'/' as u16 { b'\\' as u16 } else { c }).collect();
            CreateFileMoniker(wz(&p).as_ptr(), &mut o);
        }
    }
    Ref::take(o)
}

/// Whether two monikers (0: none) have the same name, case ignored.
pub fn same(a: usize, b: usize) -> bool {
    let key = |m| name_of(m).map(|s| s.iter().map(|&c| if c < 128 { (c as u8).to_ascii_lowercase() as u16 } else { c }).collect::<Wide>());
    a == b || (a != 0 && b != 0 && key(a) == key(b))
}

// ---- Streams ----

/// IStream::Read of exactly `n` bytes.
pub fn read(stm: usize, n: usize) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0u8);
    let mut at = 0;
    while at < n {
        let mut got = 0u32;
        let r = call(stm, 3, &[v[at..].as_mut_ptr() as usize, n - at, &mut got as *mut u32 as usize]);
        if failed(r) || got == 0 {
            return None;
        }
        at += got as usize;
    }
    Some(v)
}

pub fn read32(stm: usize) -> Option<u32> {
    read(stm, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn write(stm: usize, b: &[u8]) -> u32 {
    let mut n = 0u32;
    call(stm, 4, &[b.as_ptr() as usize, b.len(), &mut n as *mut u32 as usize])
}
