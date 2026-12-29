//! COM plumbing: thunks for the vtables, calls of other objects' methods,
//! GUIDs, wide strings, BSTRs and VARIANTs (W32OLE's).

use alloc::vec::Vec;

pub type Fp = unsafe extern "C" fn();

#[repr(C)]
pub struct Vtbl<const N: usize>(pub [Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

/// `com_thunks! { thunk => rust_fn, argument_bytes; ... }`: a vtable's
/// entries. Windows programs call with the stack 4-byte aligned and Rust
/// code wants 16: each thunk realigns it, copies the arguments (`this`
/// included), calls the Rust function (cdecl) and returns as stdcall. In x64 the Rust
/// function has the convention already.
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            #[cfg(target_arch = "x86_64")]
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)),
                concat!(stringify!($t), ":"),
                "jmp {f}",
                f = sym $f,
            );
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
pub const E_FAIL: u32 = 0x8000_4005;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
pub const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;
pub const DISP_E_MEMBERNOTFOUND: u32 = 0x8002_0003;
pub const DISP_E_UNKNOWNNAME: u32 = 0x8002_0006;
pub const DISP_E_BADPARAMCOUNT: u32 = 0x8002_000E;
pub const DISP_E_PARAMNOTOPTIONAL: u32 = 0x8002_000F;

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

/// The OLE controls' GUIDs, B196B2xx-BAB4-101A-B69C-00AA00341D07.
pub const fn ctl(d1: u32) -> Guid {
    guid(0xB196_B200 | d1, 0xBAB4, 0x101A, [0xB6, 0x9C, 0x00, 0xAA, 0x00, 0x34, 0x1D, 0x07])
}

/// exdisp.h's first GUIDs, EAB22ACx-30C1-11CF-A7EB-0000C05BAE0B.
pub const fn shdocvw(d1: u32) -> Guid {
    guid(0xEAB2_2AC0 | d1, 0x30C1, 0x11CF, [0xA7, 0xEB, 0x00, 0x00, 0xC0, 0x5B, 0xAE, 0x0B])
}

pub const IID_NULL: Guid = [0; 16];
pub const IID_IUNKNOWN: Guid = ole(0);
pub const IID_ICLASSFACTORY: Guid = ole(1);
pub const IID_IDISPATCH: Guid = ole(0x0002_0400);
pub const IID_IPERSIST: Guid = ole(0x10C);
pub const IID_IVIEWOBJECT: Guid = ole(0x10D);
pub const IID_IOLEOBJECT: Guid = ole(0x112);
pub const IID_IOLEINPLACEOBJECT: Guid = ole(0x113);
pub const IID_IOLEWINDOW: Guid = ole(0x114);
pub const IID_IOLEINPLACEACTIVEOBJECT: Guid = ole(0x117);
pub const IID_IOLEINPLACESITE: Guid = ole(0x119);
pub const IID_IVIEWOBJECT2: Guid = ole(0x127);
pub const IID_IPERSISTSTREAMINIT: Guid = guid(0x7FD5_2380, 0x4E07, 0x101B, [0xAE, 0x2D, 0x08, 0x00, 0x2B, 0x2E, 0xC7, 0x13]);
pub const IID_IPERSISTSTORAGE: Guid = guid(0x0000_010A, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_IPERSISTPROPERTYBAG: Guid = guid(0x37D8_4F60, 0x42CB, 0x11CE, [0x81, 0x35, 0x00, 0xAA, 0x00, 0x4B, 0xB8, 0x51]);
pub const IID_IPROVIDECLASSINFO: Guid = ctl(0x83);
pub const IID_ICONNECTIONPOINTCONTAINER: Guid = ctl(0x84);
pub const IID_ICONNECTIONPOINT: Guid = ctl(0x86);
pub const IID_IOLECONTROL: Guid = ctl(0x88);
pub const IID_IPROVIDECLASSINFO2: Guid = guid(0xA6BC_3AC0, 0xDBAA, 0x11CE, [0x9D, 0xE3, 0x00, 0xAA, 0x00, 0x4B, 0xB8, 0x51]);

pub const IID_IWEBBROWSER: Guid = shdocvw(1);
pub const DIID_DWEBBROWSEREVENTS: Guid = shdocvw(2);
pub const IID_IWEBBROWSERAPP: Guid = ole(0x0002_DF05);
pub const IID_IWEBBROWSER2: Guid = guid(0xD30C_1661, 0xCDAF, 0x11D0, [0x8A, 0x3E, 0x00, 0xC0, 0x4F, 0xC9, 0xE2, 0x6E]);
pub const DIID_DWEBBROWSEREVENTS2: Guid = guid(0x34A7_15A0, 0x6587, 0x11D0, [0x92, 0x4A, 0x00, 0x20, 0xAF, 0xC7, 0xAC, 0x4D]);
pub const CLSID_WEBBROWSER: Guid = guid(0x8856_F961, 0x340A, 0x11D0, [0xA9, 0x6B, 0x00, 0xC0, 0x4F, 0xD7, 0x05, 0xA2]);
pub const CLSID_WEBBROWSER_V1: Guid = shdocvw(3);

unsafe extern "stdcall" {
    #[link_name = "W32OLE.SysAllocStringLen"]
    fn SysAllocStringLen(s: *const u16, n: u32) -> usize;
    #[link_name = "W32OLE.SysFreeString"]
    fn SysFreeString(b: usize);
    #[link_name = "W32OLE.SysStringLen"]
    fn SysStringLen(b: usize) -> u32;
    #[link_name = "W32OLE.VariantClear"]
    pub fn VariantClear(v: *mut Variant) -> u32;
    #[link_name = "W32OLE.VariantCopy"]
    pub fn VariantCopy(d: *mut Variant, s: *const Variant) -> u32;
    #[link_name = "W32OLE.VariantCopyInd"]
    pub fn VariantCopyInd(d: *mut Variant, s: *const Variant) -> u32;
    #[link_name = "W32OLE.VariantChangeType"]
    fn VariantChangeType(d: *mut Variant, s: *const Variant, flags: u16, vt: u16) -> u32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
}

/// Whether the control's calls are traced (SET W32IE=1).
pub fn tracing() -> bool {
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(b"W32IE\0".as_ptr(), &mut p) } == 0;
        ON.store(on as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

pub fn trace(a: core::fmt::Arguments) {
    let mut s = alloc::format!("w32ie: {a}");
    s.push('\0');
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {
        if $crate::com::tracing() {
            $crate::com::trace(format_args!($($t)*));
        }
    };
}

// ---- Other objects ----

/// Method `slot` of a COM object with `args` (`obj` goes first); EAX.
pub fn call(obj: usize, slot: usize, args: &[usize]) -> u32 {
    use core::mem::transmute as t;
    type F<A> = A;
    unsafe {
        let f = *(*(obj as *const *const usize)).add(slot);
        let a = |i: usize| args[i];
        match args.len() {
            0 => t::<_, F<extern "stdcall" fn(usize) -> u32>>(f)(obj),
            1 => t::<_, F<extern "stdcall" fn(usize, usize) -> u32>>(f)(obj, a(0)),
            2 => t::<_, F<extern "stdcall" fn(usize, usize, usize) -> u32>>(f)(obj, a(0), a(1)),
            3 => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2)),
            4 => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3)),
            5 => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4)),
            6 => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4), a(5)),
            7 => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4), a(5), a(6)),
            _ => t::<_, F<extern "stdcall" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize) -> u32>>(f)(obj, a(0), a(1), a(2), a(3), a(4), a(5), a(6), a(7)),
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

pub fn query(o: usize, iid: &Guid) -> Option<Ref> {
    if o == 0 {
        return None;
    }
    let mut v = 0usize;
    let r = call(o, 0, &[iid as *const Guid as usize, &mut v as *mut usize as usize]);
    if failed(r) { None } else { Ref::take(v) }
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

/// Write an out parameter, if there is one: a pointer or handle.
pub fn put(p: *mut usize, v: usize) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

/// A number of 32 bits.
pub fn put32(p: *mut u32, v: u32) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

pub fn put16(p: *mut u16, v: u16) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

pub fn guid_at(p: *const Guid) -> Guid {
    if p.is_null() { IID_NULL } else { unsafe { p.read_unaligned() } }
}

// ---- Strings ----

pub type Wide = Vec<u16>;

pub fn w(s: &str) -> Wide {
    s.encode_utf16().collect()
}

pub fn wz(s: &[u16]) -> Wide {
    let mut v = s.to_vec();
    v.push(0);
    v
}

pub fn wide(p: usize) -> Wide {
    if p == 0 {
        return Wide::new();
    }
    let p = p as *const u16;
    let mut n = 0;
    while unsafe { p.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    (0..n).map(|i| unsafe { p.add(i).read_unaligned() }).collect()
}

pub fn show(s: &[u16]) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(s)
}

pub fn bstr(s: &[u16]) -> usize {
    unsafe { SysAllocStringLen(s.as_ptr(), s.len() as u32) }
}

/// A BSTR's text (null: empty).
pub fn bstr_text(b: usize) -> Wide {
    if b == 0 {
        return Wide::new();
    }
    let n = unsafe { SysStringLen(b) } as usize;
    (0..n).map(|i| unsafe { (b as *const u16).add(i).read_unaligned() }).collect()
}

pub fn free_bstr(b: usize) {
    if b != 0 {
        unsafe { SysFreeString(b) };
    }
}

// ---- VARIANTs ----

pub const VT_EMPTY: u16 = 0;
pub const VT_I4: u16 = 3;
pub const VT_BSTR: u16 = 8;
pub const VT_DISPATCH: u16 = 9;
pub const VT_BOOL: u16 = 11;
pub const VT_VARIANT: u16 = 12;
pub const VT_BYREF: u16 = 0x4000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Variant {
    pub vt: u16,
    pub r: [u16; 3],
    pub lo: usize,
    pub hi: usize,
}

/// EXCEPINFO.
#[repr(C)]
#[derive(Default)]
pub struct ExcepInfo {
    pub code: u16,
    pub r: u16,
    pub source: usize,
    pub desc: usize,
    pub help: usize,
    pub context: u32,
    pub reserved: usize,
    pub deferred: usize,
    pub scode: u32,
}

impl Variant {
    pub fn of(vt: u16, lo: usize) -> Variant {
        Variant { vt, lo, ..Default::default() }
    }
    pub fn i4(v: i32) -> Variant {
        Variant::of(VT_I4, v as u32 as usize)
    }
    /// A VT_R8.
    pub fn r8(v: f64) -> Variant {
        let b = v.to_bits();
        Variant { vt: 5, r: [0; 3], lo: b as usize, hi: if cfg!(target_arch = "x86") { (b >> 32) as usize } else { 0 } }
    }
    pub fn as_f64(&self) -> f64 {
        f64::from_bits(if cfg!(target_arch = "x86") { self.lo as u64 | (self.hi as u64) << 32 } else { self.lo as u64 })
    }
    pub fn str(s: &[u16]) -> Variant {
        Variant::of(VT_BSTR, bstr(s))
    }
    pub fn bool(b: bool) -> Variant {
        Variant::of(VT_BOOL, if b { 0xFFFF } else { 0 })
    }
}

/// A VARIANT argument (maybe by reference) as another type; None when it
/// is missing, empty or does not convert.
pub fn convert(v: *const Variant, vt: u16) -> Option<Variant> {
    if v.is_null() {
        return None;
    }
    let mut a = Variant::default();
    let mut b = Variant::default();
    unsafe {
        if failed(VariantCopyInd(&mut a, v)) || a.vt == VT_EMPTY || a.vt == 10 {
            VariantClear(&mut a);
            return None;
        }
        let r = VariantChangeType(&mut b, &a, 0, vt);
        VariantClear(&mut a);
        if failed(r) {
            return None;
        }
    }
    Some(b)
}

pub fn var_text(v: *const Variant) -> Option<Wide> {
    let mut c = convert(v, VT_BSTR)?;
    let s = bstr_text(c.lo);
    unsafe { VariantClear(&mut c) };
    Some(s)
}

pub fn var_i32(v: *const Variant) -> Option<i32> {
    convert(v, VT_I4).map(|c| c.lo as i32)
}

pub fn var_bool(v: *const Variant) -> Option<bool> {
    convert(v, VT_BOOL).map(|c| c.lo as u16 != 0)
}

/// Put a VARIANT result, if one is wanted.
pub fn put_var(out: *mut Variant, v: Variant) {
    if out.is_null() {
        let mut v = v;
        unsafe { VariantClear(&mut v) };
    } else {
        unsafe { out.write_unaligned(v) };
    }
}
