//! COM plumbing: vtables, references held, other objects' methods.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::*};

pub type Fp = unsafe extern "C" fn();

#[repr(C)]
pub struct Vtbl<const N: usize>(pub [Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

/// `com_thunks! { thunk => rust_fn, argument_bytes; ... }`: a vtable's
/// entries. Windows programs call with the stack 4-byte aligned and Rust
/// code wants 16: each thunk realigns it, copies the arguments (`this`
/// included), calls the Rust function (cdecl) and returns as stdcall. For
/// x64 they are one convention.
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            #[cfg(target_arch = "x86_64")]
            core::arch::global_asm!(concat!(".globl ", stringify!($t)), concat!(stringify!($t), ":"), "jmp {f}", f = sym $f);
            #[cfg(target_arch = "x86")]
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

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_POINTER: u32 = 0x8000_4003;
pub const E_OUTOFMEMORY: u32 = 0x8007_000E;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
pub const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;
pub const WRONG_STATE: u32 = 0x8898_2f04;
pub const UNKNOWN_IMAGE: u32 = 0x8898_2f07;
pub const NOT_INITIALIZED: u32 = 0x8898_2f0c;
pub const NO_THUMBNAIL: u32 = 0x8898_2f44;
pub const NO_PALETTE: u32 = 0x8898_2f45;
pub const NO_COMPONENT: u32 = 0x8898_2f50;
pub const BAD_IMAGE: u32 = 0x8898_2f60;
pub const FRAME_MISSING: u32 = 0x8898_2f62;
pub const STREAM_WRITE: u32 = 0x8898_2f71;
pub const STREAM_READ: u32 = 0x8898_2f72;
pub const UNSUPPORTED_FORMAT: u32 = 0x8898_2f80;
pub const UNSUPPORTED: u32 = 0x8898_2f81;
pub const SMALL_BUFFER: u32 = 0x8898_2f8c;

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

pub const fn ole(d1: u32) -> Guid {
    guid(d1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

/// The interfaces numbered xxxxxxxx-A8F2-4877-BA0A-FD2B6645FB94.
pub const fn wi(d1: u32) -> Guid {
    guid(d1, 0xa8f2, 0x4877, [0xba, 0x0a, 0xfd, 0x2b, 0x66, 0x45, 0xfb, 0x94])
}

pub const IID_IUNKNOWN: Guid = ole(0);
pub const IID_ICLASSFACTORY: Guid = ole(1);

unsafe extern "stdcall" {
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
}

/// Whether calls worth knowing of are traced (SET W32WIC=1).
pub fn tracing() -> bool {
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(b"W32WIC\0".as_ptr(), &mut p) } == 0;
        ON.store(on as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

pub fn trace(a: core::fmt::Arguments) {
    if tracing() {
        let s = alloc::format!("wic: {a}\0");
        unsafe { OutputDebugStringA(s.as_ptr()) };
    }
}

// ---- This DLL's objects ----

/// An object: its vtable, its references (pictures go between threads)
/// and what it is.
#[repr(C)]
pub struct Obj<T> {
    vtbl: *const Fp,
    refs: AtomicU32,
    pub v: T,
}

/// A new object with one reference, the caller's.
pub fn make<T, const N: usize>(vtbl: &'static Vtbl<N>, v: T) -> usize {
    Box::into_raw(Box::new(Obj { vtbl: vtbl.0.as_ptr(), refs: AtomicU32::new(1), v })) as usize
}

pub fn is_of<const N: usize>(o: usize, vtbl: &'static Vtbl<N>) -> bool {
    o != 0 && unsafe { *(o as *const *const Fp) } == vtbl.0.as_ptr()
}

pub(crate) unsafe extern "C" fn addref(this: &Obj<()>) -> u32 {
    this.refs.fetch_add(1, Relaxed) + 1
}

pub(crate) unsafe extern "C" fn unref<T>(this: *mut Obj<T>) -> u32 {
    let n = unsafe { (*this).refs.fetch_sub(1, AcqRel) } - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    n
}

/// QueryInterface of an object with one vtable for all its interfaces.
pub fn query_self(this: usize, iid: *const Guid, o: *mut usize, has: &[Guid], what: &str) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    if g == IID_IUNKNOWN || has.contains(&g) {
        add_ref(this);
        put(o, this);
        return S_OK;
    }
    trace(format_args!("{what}::QueryInterface {g:02x?}: none"));
    put(o, 0);
    E_NOINTERFACE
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
            _ => t::<_, S<extern "stdcall" fn(usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4)),
        }
    }
}

/// IStream::Seek.
pub fn seek(stm: usize, by: i64, how: u32, at: *mut u64) -> u32 {
    let f: extern "stdcall" fn(usize, i64, u32, *mut u64) -> u32 = unsafe { core::mem::transmute(*(*(stm as *const *const usize)).add(5)) };
    f(stm, by, how, at)
}

/// IStream::SetSize.
pub fn set_size(stm: usize, n: u64) -> u32 {
    let f: extern "stdcall" fn(usize, u64) -> u32 = unsafe { core::mem::transmute(*(*(stm as *const *const usize)).add(6)) };
    f(stm, n)
}

pub fn add_ref(o: usize) {
    if o != 0 {
        call(o, 1, &[]);
    }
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
        call(self.0, 2, &[]);
    }
}

pub fn addr<T>(p: &mut T) -> usize {
    p as *mut T as usize
}

/// Write an out parameter, if there is one.
pub fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

/// Hand out a new object (or a failure).
pub fn out(o: *mut usize, r: Result<usize, u32>) -> u32 {
    if o.is_null() {
        if let Ok(r) = r {
            drop(Ref::take(r));
        }
        return E_INVALIDARG;
    }
    match r {
        Ok(v) => {
            put(o, v);
            S_OK
        }
        Err(e) => {
            put(o, 0);
            e
        }
    }
}

pub fn put_guid(p: *mut Guid, g: &Guid) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe { p.write_unaligned(*g) };
    S_OK
}

pub fn put_f64(p: *mut f64, v: f64) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

/// A string for a (length, buffer, length needed) triple.
pub fn put_str(s: &str, cch: u32, buf: *mut u16, actual: *mut u32) -> u32 {
    let v: Vec<u16> = s.encode_utf16().chain([0]).collect();
    put(actual, v.len() as u32);
    if buf.is_null() {
        return if cch == 0 { S_OK } else { E_INVALIDARG };
    }
    if (cch as usize) < v.len() {
        return SMALL_BUFFER;
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len()) };
    S_OK
}

/// What is left of a stream.
pub fn read_all(stm: usize) -> Result<Vec<u8>, u32> {
    let mut v: Vec<u8> = Vec::new();
    loop {
        let at = v.len();
        let want = (at / 2).clamp(4096, 1 << 20);
        v.try_reserve(want).map_err(|_| E_OUTOFMEMORY)?;
        v.resize(at + want, 0);
        let mut got = 0u32;
        let r = call(stm, 3, &[v[at..].as_mut_ptr() as usize, want, addr(&mut got)]);
        v.truncate(at + (got as usize).min(want));
        if failed(r) {
            return Err(if at == 0 { r } else { STREAM_READ });
        }
        if got == 0 {
            return Ok(v);
        }
    }
}

pub fn write_all(stm: usize, b: &[u8]) -> u32 {
    let mut n = 0u32;
    let r = call(stm, 4, &[b.as_ptr() as usize, b.len(), addr(&mut n)]);
    if failed(r) { r } else if n as usize == b.len() { S_OK } else { STREAM_WRITE }
}
