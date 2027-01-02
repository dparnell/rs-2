//! COM objects with several interfaces, and calls of others' methods.
//!
//! An object is a [`Com`]: its references, a [`Face`] per vtable, and what
//! it is. An interface pointer is a face's address. A pin has no life of
//! its own: its references are its filter's.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicU32, Ordering::*};

pub type Fp = unsafe extern "C" fn();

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
pub const E_ABORT: u32 = 0x8000_4004;
pub const E_FAIL: u32 = 0x8000_4005;
pub const E_UNEXPECTED: u32 = 0x8000_ffff;
pub const E_OUTOFMEMORY: u32 = 0x8007_000E;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const E_PROP_ID_UNSUPPORTED: u32 = 0x8007_0490;
pub const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
pub const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;

pub fn failed(r: u32) -> bool {
    r & 0x8000_0000 != 0
}

pub type Guid = [u8; 16];

pub const GUID_NULL: Guid = [0; 16];

pub const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]]
}

/// The GUID at `p`; GUID_NULL without one.
pub fn guid_at(p: usize) -> Guid {
    if p == 0 { GUID_NULL } else { unsafe { (p as *const Guid).read_unaligned() } }
}

pub const IID_IUNKNOWN: Guid = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ICLASSFACTORY: Guid = guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_IPERSIST: Guid = guid(0x10c, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

// ---- This DLL's objects ----

#[repr(C)]
pub struct Face {
    vtbl: *const Fp,
    obj: *const Head,
}

/// A vtable and the interfaces it is.
pub struct Def {
    pub iids: &'static [Guid],
    pub vtbl: &'static [Fp],
}

unsafe impl Sync for Def {}

#[repr(C)]
pub struct Head {
    refs: AtomicU32,
    /// The object whose references this one's are (a pin's filter).
    owner: *const Head,
    defs: &'static [Def],
    faces: Box<[Face]>,
    /// What to do without references.
    zero: unsafe fn(*const Head),
    pub what: &'static str,
}

#[repr(C)]
pub struct Com<T> {
    pub head: Head,
    pub v: T,
}

impl<T> core::ops::Deref for Com<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.v
    }
}

/// A new object with one reference, the caller's.
pub fn make<'a, T>(what: &'static str, defs: &'static [Def], v: T) -> &'a Com<T> {
    make_with(what, defs, core::ptr::null(), free::<T>, v)
}

pub fn make_with<'a, T>(what: &'static str, defs: &'static [Def], owner: *const Head, zero: unsafe fn(*const Head), v: T) -> &'a Com<T> {
    let p = Box::into_raw(Box::new(Com { head: Head { refs: AtomicU32::new(1), owner, defs, faces: Box::new([]), zero, what }, v }));
    let c = unsafe { &mut *p };
    c.head.faces = defs.iter().map(|d| Face { vtbl: d.vtbl.as_ptr(), obj: p as *const Head }).collect();
    c
}

pub unsafe fn free<T>(p: *const Head) {
    drop(unsafe { Box::from_raw(p as *mut Com<T>) });
}

impl<T> Com<T> {
    /// Interface `i` of `defs`.
    pub fn face(&self, i: usize) -> usize {
        &self.head.faces[i] as *const Face as usize
    }

    /// A reference to it.
    pub fn me(&self) -> Ref {
        addref_head(&self.head);
        Ref(self.face(0))
    }

    /// The first reference, which `make` gave.
    pub fn take(&self) -> Ref {
        Ref(self.face(0))
    }
}

/// The object an interface pointer of this DLL's is of.
pub fn this<'a, T>(p: usize) -> &'a Com<T> {
    unsafe { &*((*(p as *const Face)).obj as *const Com<T>) }
}

pub fn head<'a>(p: usize) -> &'a Head {
    unsafe { &*(*(p as *const Face)).obj }
}

/// The object behind an interface pointer whose vtable is `vtbl` (so it is
/// one of this DLL's).
pub fn ours<'a, T>(p: usize, vtbl: &'static [Fp]) -> Option<&'a Com<T>> {
    (p != 0 && unsafe { *(p as *const *const Fp) } == vtbl.as_ptr()).then(|| this(p))
}

fn addref_head(h: &Head) -> u32 {
    let h = if h.owner.is_null() { h } else { unsafe { &*h.owner } };
    h.refs.fetch_add(1, Relaxed) + 1
}

unsafe extern "C" fn query(p: usize, iid: usize, o: *mut usize) -> u32 {
    if o.is_null() || iid == 0 {
        return E_POINTER;
    }
    let (g, h) = (guid_at(iid), head(p));
    let i = if g == IID_IUNKNOWN { Some(0) } else { h.defs.iter().position(|d| d.iids.contains(&g)) };
    let Some(i) = i else {
        crate::log!("{}: no interface {}", h.what, crate::guid_text(&g));
        put0(o);
        return E_NOINTERFACE;
    };
    addref_head(h);
    unsafe { o.write_unaligned(&h.faces[i] as *const Face as usize) };
    S_OK
}

fn put0(o: *mut usize) {
    unsafe { o.write_unaligned(0) };
}

unsafe extern "C" fn addref(p: usize) -> u32 {
    addref_head(head(p))
}

unsafe extern "C" fn release(p: usize) -> u32 {
    let h = head(p);
    let h = if h.owner.is_null() { h } else { unsafe { &*h.owner } };
    let n = h.refs.fetch_sub(1, AcqRel) - 1;
    if n == 0 {
        unsafe { (h.zero)(h) };
    }
    n
}

/// An object that was without references has one again (a sample handed
/// out once more).
pub fn revive(h: &Head) {
    h.refs.store(1, Release);
}

unsafe extern "C" fn no_type_count(_p: usize, n: *mut u32) -> u32 {
    crate::sys::put(n, 0);
    S_OK
}

/// A method that is not here, by its number of arguments.
pub(crate) unsafe extern "C" fn none(_p: usize) -> u32 {
    E_NOTIMPL
}

com_thunks! {
    __cap_query => query, 12;
    __cap_addref => addref, 4;
    __cap_release => release, 4;
    __cap_types => no_type_count, 8;
    __cap_none0 => none, 4;
    __cap_none1 => none, 8;
    __cap_none2 => none, 12;
    __cap_none3 => none, 16;
    __cap_none4 => none, 20;
    __cap_none5 => none, 24;
    __cap_none7 => none, 32;
    __cap_none8 => none, 36;
}

// ---- Others' objects ----

/// Method `slot` of a COM object with `args` (`obj` goes first).
pub fn call(obj: usize, slot: usize, args: &[usize]) -> u32 {
    use core::mem::transmute as t;
    type A = usize;
    unsafe {
        let f = *(*(obj as *const *const usize)).add(slot);
        match *args {
            [] => t::<_, extern "stdcall" fn(A) -> u32>(f)(obj),
            [a] => t::<_, extern "stdcall" fn(A, A) -> u32>(f)(obj, a),
            [a, b] => t::<_, extern "stdcall" fn(A, A, A) -> u32>(f)(obj, a, b),
            [a, b, c] => t::<_, extern "stdcall" fn(A, A, A, A) -> u32>(f)(obj, a, b, c),
            [a, b, c, d] => t::<_, extern "stdcall" fn(A, A, A, A, A) -> u32>(f)(obj, a, b, c, d),
            _ => unreachable!(),
        }
    }
}

/// A method with a time as its argument.
pub fn call_time(obj: usize, slot: usize, t: i64) -> u32 {
    let f: extern "stdcall" fn(usize, i64) -> u32 = unsafe { core::mem::transmute(*(*(obj as *const *const usize)).add(slot)) };
    f(obj, t)
}

pub fn addr<T>(p: &mut T) -> usize {
    p as *mut T as usize
}

/// A reference held: released when dropped.
#[derive(PartialEq)]
pub struct Ref(usize);

impl Ref {
    /// One of the caller's, AddRef'd (null: none).
    pub fn of(o: usize) -> Option<Ref> {
        (o != 0).then(|| {
            call(o, 1, &[]);
            Ref(o)
        })
    }

    /// One handed over.
    pub fn take(o: usize) -> Option<Ref> {
        // (Made only then: a Ref releases.)
        if o == 0 { None } else { Some(Ref(o)) }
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

    pub fn query(&self, iid: &Guid) -> Option<Ref> {
        query_of(self.0, iid)
    }

    /// What a method with one out parameter gives.
    pub fn get_from(&self, slot: usize) -> Option<Ref> {
        let mut o = 0;
        let r = call(self.0, slot, &[addr(&mut o)]);
        Ref::take(o).filter(|_| !failed(r))
    }

    /// The same object: one IUnknown.
    pub fn same(&self, other: usize) -> bool {
        self.0 == other || (other != 0 && self.query(&IID_IUNKNOWN).map(|r| r.0) == query_of(other, &IID_IUNKNOWN).map(|r| r.0))
    }
}

pub fn query_of(o: usize, iid: &Guid) -> Option<Ref> {
    if o == 0 {
        return None;
    }
    let mut p = 0;
    let r = call(o, 0, &[iid.as_ptr() as usize, addr(&mut p)]);
    Ref::take(p).filter(|_| r == S_OK)
}

impl Clone for Ref {
    fn clone(&self) -> Ref {
        call(self.0, 1, &[]);
        Ref(self.0)
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        call(self.0, 2, &[]);
    }
}

/// Hand out an interface pointer (or a failure).
pub fn out(o: *mut usize, r: Result<Ref, u32>) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let (v, e) = match r {
        Ok(v) => (v.give(), S_OK),
        Err(e) => (0, e),
    };
    unsafe { o.write_unaligned(v) };
    e
}
