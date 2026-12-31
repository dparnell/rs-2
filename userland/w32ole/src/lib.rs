//! W32OLE.DLL: OLE32 and OLEAUT32 of rs2's Win32 layer (docs/WIN32.md,
//! stage 3). What programs need even when they use no COM objects:
//!
//! - bstr.rs: BSTRs (SysAllocString and friends), which Delphi's
//!   WideString and many C++ runtimes are built on;
//! - variant.rs: VARIANTs (VariantInit, VariantClear, VariantCopy,
//!   VariantChangeType);
//! - safearray.rs: SAFEARRAYs;
//! - context.rs: CoInitialize, apartments, contexts, the free-threaded
//!   marshaler.
//! - com.rs: CoTaskMem, GUIDs and their strings (CoInitialize
//!   succeeds; CoCreateInstance then says the class is not registered, as
//!   on a Windows without it), the error info calls.
//!
//! - typelib.rs, sltg.rs, msft.rs: type libraries (LoadTypeLib,
//!   LoadRegTypeLib, RegisterTypeLib) read from MSFT and SLTG .tlb files
//!   and TYPELIB resources, with stdole2's IUnknown and IDispatch built in;
//! - typeinfo.rs: ITypeLib and ITypeInfo over them;
//! - invoke.rs: ITypeInfo::Invoke, DispCallFunc, DispInvoke,
//!   CreateStdDispatch, DispGetIDsOfNames, DispGetParam;
//! - errinfo.rs: the error info objects (CreateErrorInfo, SetErrorInfo,
//!   GetErrorInfo);
//! - rpc.rs, wire.rs, proxy.rs, stub.rs: out-of-process COM: local
//!   servers (CoRegisterClassObject, CoCreateInstance with
//!   CLSCTX_LOCAL_SERVER), proxies and stubs for IUnknown, IDispatch,
//!   IClassFactory and type library interfaces, the running object table.
//! - inproc.rs: proxies between the apartments of one process, the global
//!   interface table, MIDL's proxy DLLs.
//!
//! The rest of OLE32 and OLEAUT32 (monikers, OLE's drag and drop...) are
//! W32STUB's polite stubs: the kernel binds an import W32OLE lacks to
//! them.
//!
//! Memory is W32KERN's LocalAlloc (as LocalAlloc's handles are pointers,
//! LocalFree frees a BSTR's block too).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod bstr;
mod com;
mod context;
mod create;
mod dataobj;
mod oledate;
mod ndr;
mod package;
mod errinfo;
mod font;
mod handler;
mod inproc;
mod invoke;
mod link;
mod moniker;
mod msft;
mod msftw;
mod ole2;
mod oleproxy;
mod propvar;
mod proxy;
mod recinfo;
mod rpc;
mod rpcrt;
mod safearray;
mod sltg;
mod storage;
mod stub;
mod sxs;
#[cfg(target_arch = "x86")]
mod thunks;
mod typecomp;
mod typeinfo;
mod typelib;
mod uuid;
mod urlmon;
mod urlsec;
mod varfmt;
mod variant;
mod varmath;
mod winrt;
mod wire;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer, handle, WPARAM or LPARAM (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

/// A handle to return, or for a structure: sign-extended in Win64.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_OUTOFMEMORY: u32 = 0x8007_000e;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const E_POINTER: u32 = 0x8000_4003;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.OutputDebugStringA"]
    pub fn OutputDebugStringA(s: *const u8);
    #[link_name = "W32KERN.GetCurrentThreadId"]
    pub fn GetCurrentThreadId() -> u32;
    #[link_name = "W32KERN.GetCurrentProcessId"]
    pub fn GetCurrentProcessId() -> u32;
    #[link_name = "W32KERN.Sleep"]
    pub fn Sleep(ms: u32);
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    pub fn GetSystemTimeAsFileTime(ft: *mut u64);
    #[link_name = "W32KERN.LocalAlloc"]
    pub fn LocalAlloc(flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.LocalReAlloc"]
    pub fn LocalReAlloc(h: usize, n: usize, flags: u32) -> usize;
    #[link_name = "W32KERN.LocalFree"]
    pub fn LocalFree(h: usize) -> usize;
    #[link_name = "W32KERN.LocalSize"]
    pub fn LocalSize(h: usize) -> usize;
}

const LMEM_ZEROINIT: u32 = 0x40;
const LMEM_MOVEABLE: u32 = 0x2;

/// `n` zeroed bytes (null if there is no memory).
pub fn alloc_zeroed(n: usize) -> *mut u8 {
    unsafe { LocalAlloc(LMEM_ZEROINIT, n.max(1)) as *mut u8 }
}

/// Resize a block from [`alloc_zeroed`] (its new bytes zeroed).
pub fn realloc(p: *mut u8, n: usize) -> *mut u8 {
    if p.is_null() {
        return alloc_zeroed(n);
    }
    unsafe { LocalReAlloc(p as usize, n.max(1), LMEM_MOVEABLE | LMEM_ZEROINIT) as *mut u8 }
}

pub fn free(p: *mut u8) {
    if !p.is_null() {
        unsafe { LocalFree(p as usize) };
    }
}

/// A COM object's IUnknown::AddRef (vtable slot 1) or Release (slot 2).
pub unsafe fn unknown_call(obj: usize, slot: usize) -> u32 {
    if obj == 0 {
        return 0;
    }
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let f: unsafe extern "stdcall" fn(usize) -> u32 = core::mem::transmute(*vtbl.add(slot));
        f(obj)
    }
}

pub unsafe fn add_ref(obj: usize) {
    unsafe { unknown_call(obj, 1) };
}

pub unsafe fn release(obj: usize) {
    unsafe { unknown_call(obj, 2) };
}

/// A NUL-terminated wide string (empty for NULL).
pub unsafe fn wstr<'a>(s: *const u16) -> &'a [u16] {
    if s.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(s, n) }
}

pub const E_FAIL: u32 = 0x8000_4005;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_UNEXPECTED: u32 = 0x8000_ffff;

/// A line in the kernel's log (OutputDebugString), for tracing.
pub fn trace(args: core::fmt::Arguments) {
    let mut s = alloc::format!("w32ole t{}: {args}", unsafe { GetCurrentThreadId() });
    s.push('\0');
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

/// Whether W32OLE traces its calls (SET W32OLE=1).
pub fn tracing() -> bool {
    static ON: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(2);
    match ON.load(core::sync::atomic::Ordering::Relaxed) {
        2 => {
            let mut p: *const u8 = core::ptr::null();
            let on = unsafe { os2::DosScanEnv(b"W32OLE\0".as_ptr(), &mut p) } == 0;
            ON.store(on as u32, core::sync::atomic::Ordering::Relaxed);
            on
        }
        v => v == 1,
    }
}

/// A spin lock (yielding while taken). Not re-entrant: never call out to
/// programs' code while holding one.
pub struct Lock(core::sync::atomic::AtomicBool);

impl Lock {
    pub const fn new() -> Self {
        Lock(core::sync::atomic::AtomicBool::new(false))
    }
}

/// Process-wide data guarded by a [`Lock`].
pub struct Global<T> {
    lock: Lock,
    v: core::cell::UnsafeCell<T>,
}

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global { lock: Lock::new(), v: core::cell::UnsafeCell::new(v) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        use core::sync::atomic::Ordering;
        while self.lock.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.v.get() });
        self.lock.0.store(false, Ordering::Release);
        r
    }
}

/// An entry thunk for a COM method (or any function programs call): it
/// realigns the stack to 16 bytes for Rust, copies the `$n` 4-byte
/// arguments, calls `$target` and returns as stdcall. Programs get the
/// thunk's address (`$label`) in vtables.
#[cfg(target_arch = "x86")]
#[macro_export]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(
            concat!(".globl ", stringify!($label)),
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

/// In Win64 a function can be called as it is; the label is its other
/// name. (`$n` counts the 32-bit stack's dwords.)
#[cfg(target_arch = "x86_64")]
#[macro_export]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(
            concat!(".globl ", stringify!($label)),
            concat!(stringify!($label), ":"),
            "jmp {f}",
            f = sym $target,
        );
        unsafe extern "C" {
            fn $label();
        }
    };
}

/// Call a COM method: slot `slot` of `obj`'s vtable, with `args` (each as
/// `call_stdcall` takes them; `obj` goes first). Returns EAX.
pub unsafe fn call_method(obj: usize, slot: usize, args: &[usize]) -> u32 {
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let f = *vtbl.add(slot);
        let mut all = alloc::vec::Vec::with_capacity(args.len() + 1);
        all.push(obj);
        all.extend_from_slice(args);
        invoke::call_stdcall(f, &all).0 as u32
    }
}

/// QueryInterface on `obj` (null on failure).
pub unsafe fn query(obj: usize, iid: &com::Guid) -> usize {
    if obj == 0 {
        return 0;
    }
    let mut out = 0usize;
    let r = unsafe { call_method(obj, 0, &[iid as *const com::Guid as usize, &mut out as *mut usize as usize]) };
    if r == S_OK { out } else { 0 }
}

/// f64's `%` calls it; x64 Windows targets take it from the C library,
/// which these DLLs do without.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
extern "C" fn fmod(a: f64, b: f64) -> f64 {
    libm::fmod(a, b)
}
