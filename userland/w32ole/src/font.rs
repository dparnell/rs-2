//! The standard font object (OleCreateFontIndirect, OLEPRO32's): IFont,
//! IFontDisp (its properties through IDispatch) and a connection point
//! for IPropertyNotifySink, which hears of each change. Delphi's
//! GetOleFont makes one for every font an ActiveX control and its
//! container share, and watches it that way.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IDISPATCH, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::variant::{Variant, VariantChangeType, VariantClear, VariantInit};
use crate::{bstr, handle, PTR, call_method, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};

pub const IID_IFONT: Guid = Guid { d1: 0xbef6_e002, d2: 0xa874, d3: 0x101a, d4: [0x8b, 0xba, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab] };
pub const IID_IFONTDISP: Guid = Guid { d1: 0xbef6_e003, d2: 0xa874, d3: 0x101a, d4: [0x8b, 0xba, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab] };
const IID_ICONNECTIONPOINTCONTAINER: Guid =
    Guid { d1: 0xb196_b284, d2: 0xbab4, d3: 0x101a, d4: [0xb6, 0x9c, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07] };
const IID_ICONNECTIONPOINT: Guid = Guid { d1: 0xb196_b286, d2: 0xbab4, d3: 0x101a, d4: [0xb6, 0x9c, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07] };
const IID_IPROPERTYNOTIFYSINK: Guid =
    Guid { d1: 0x9bfb_bc02, d2: 0xeff1, d3: 0x101a, d4: [0x84, 0xed, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07] };

const DISPID_FONT_NAME: i32 = 0;
const DISPID_FONT_SIZE: i32 = 2;
const DISPID_FONT_BOLD: i32 = 3;
const DISPID_FONT_ITALIC: i32 = 4;
const DISPID_FONT_UNDER: i32 = 5;
const DISPID_FONT_STRIKE: i32 = 6;
const DISPID_FONT_WEIGHT: i32 = 7;
const DISPID_FONT_CHARSET: i32 = 8;

const DISP_E_MEMBERNOTFOUND: u32 = 0x8002_0003;
const DISP_E_UNKNOWNNAME: u32 = 0x8002_0006;
const DISP_E_BADPARAMCOUNT: u32 = 0x8002_000e;
const CONNECT_E_NOCONNECTION: u32 = 0x8004_0200;
const CONNECT_E_CANNOTCONNECT: u32 = 0x8004_0202;

const VT_I2: u16 = 2;
const VT_CY: u16 = 6;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;

#[repr(C)]
struct Font {
    vtbl: *const usize,
    disp_vtbl: *const usize,
    cpc_vtbl: *const usize,
    cp_vtbl: *const usize,
    refs: u32,
    name: Vec<u16>,
    /// The size in points, 1/10000ths (a CY).
    size: i64,
    weight: i16,
    charset: i16,
    italic: bool,
    underline: bool,
    strike: bool,
    /// SetRatio's (logical units, HIMETRIC): an HFONT's height.
    ratio: (i32, i32),
    hfont: u32,
    sinks: Vec<(u32, usize)>,
    next: u32,
}

/// The object of any of its four interface pointers.
unsafe fn obj(p: usize) -> *mut Font {
    let v = unsafe { *(p as *const *const usize) };
    let k = if v == DISP_VTBL.ptr() {
        PTR
    } else if v == CPC_VTBL.ptr() {
        2 * PTR
    } else if v == CP_VTBL.ptr() {
        3 * PTR
    } else {
        0
    };
    (p - k) as *mut Font
}

fn new_font(f: Font) -> *mut Font {
    Box::into_raw(Box::new(f))
}

impl Font {
    fn ptr(&mut self, k: usize) -> usize {
        self as *mut Font as usize + k
    }

    fn bold(&self) -> bool {
        self.weight >= 600
    }

    /// A property changed: the HFONT goes, the sinks hear.
    fn changed(&mut self, dispid: i32) {
        self.drop_hfont();
        let sinks: Vec<usize> = self.sinks.iter().map(|s| s.1).collect();
        for s in sinks {
            unsafe { call_method(s, 3, &[dispid as usize]) };
        }
    }

    fn drop_hfont(&mut self) {
        if self.hfont != 0 {
            let f = gdi(c"DeleteObject");
            if f != 0 {
                unsafe { crate::invoke::call_stdcall(f, &[handle(self.hfont)]) };
            }
            self.hfont = 0;
        }
    }

    fn hfont(&mut self) -> u32 {
        if self.hfont != 0 {
            return self.hfont;
        }
        let f = gdi(c"CreateFontIndirectW");
        if f == 0 {
            return 0;
        }
        // LOGFONTW: the height in pixels (96 a logical inch, unless
        // SetRatio said otherwise), weight, italic, underline, strike
        // out, charset, then the face name at 28.
        let (log, him) = self.ratio;
        let pts = self.size as f64 / 10000.0;
        let h = if him > 0 { pts * 2540.0 / 72.0 * log as f64 / him as f64 } else { pts * 96.0 / 72.0 };
        let mut lf = [0u8; 92];
        lf[0..4].copy_from_slice(&(-(h + 0.5) as i32).to_le_bytes());
        lf[16..20].copy_from_slice(&(self.weight as i32).to_le_bytes());
        lf[20] = self.italic as u8;
        lf[21] = self.underline as u8;
        lf[22] = self.strike as u8;
        lf[23] = self.charset as u8;
        for (i, &c) in self.name.iter().take(31).enumerate() {
            lf[28 + 2 * i..30 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
        self.hfont = unsafe { crate::invoke::call_stdcall(f, &[lf.as_ptr() as usize]).0 as u32 };
        self.hfont
    }
}

fn gdi(name: &core::ffi::CStr) -> usize {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.LoadLibraryA"]
        fn LoadLibraryA(name: *const u8) -> usize;
        #[link_name = "W32KERN.GetProcAddress"]
        fn GetProcAddress(h: usize, name: *const u8) -> usize;
    }
    let h = unsafe { LoadLibraryA(c"GDI32.DLL".as_ptr() as *const u8) };
    if h == 0 { 0 } else { unsafe { GetProcAddress(h, name.as_ptr() as *const u8) } }
}

unsafe fn out(p: *mut usize, v: usize) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = v };
    S_OK
}

// ---- IUnknown, shared ----

unsafe extern "stdcall" fn f_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let f = unsafe { &mut *obj(this) };
    let g = unsafe { &*iid };
    let p = if *g == IID_IUNKNOWN || *g == IID_IFONT {
        f.ptr(0)
    } else if *g == IID_IFONTDISP || *g == IID_IDISPATCH {
        f.ptr(PTR)
    } else if *g == IID_ICONNECTIONPOINTCONTAINER {
        f.ptr(2 * PTR)
    } else {
        unsafe { *o = 0 };
        return E_NOINTERFACE;
    };
    f.refs += 1;
    unsafe { out(o, p) }
}

unsafe extern "stdcall" fn f_add_ref(this: usize) -> u32 {
    let f = unsafe { &mut *obj(this) };
    f.refs += 1;
    f.refs
}

unsafe extern "stdcall" fn f_release(this: usize) -> u32 {
    let p = unsafe { obj(this) };
    let f = unsafe { &mut *p };
    f.refs -= 1;
    let n = f.refs;
    if n == 0 {
        f.drop_hfont();
        for &(_, s) in &f.sinks {
            unsafe { call_method(s, 2, &[]) };
        }
        drop(unsafe { Box::from_raw(p) });
    }
    n
}

// ---- IFont ----

unsafe fn me<'a>(this: usize) -> &'a mut Font {
    unsafe { &mut *obj(this) }
}

unsafe extern "stdcall" fn get_name(this: usize, o: *mut usize) -> u32 {
    unsafe { out(o, bstr::from_slice(&me(this).name) as usize) }
}

unsafe extern "stdcall" fn put_name(this: usize, s: *const u16) -> u32 {
    if s.is_null() {
        return E_INVALIDARG;
    }
    let f = unsafe { me(this) };
    f.name = unsafe { wstr(s) }.to_vec();
    f.changed(DISPID_FONT_NAME);
    S_OK
}

unsafe extern "stdcall" fn get_size(this: usize, o: *mut i64) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { o.write_unaligned(me(this).size) };
    S_OK
}

unsafe extern "stdcall" fn put_size(this: usize, size: u64) -> u32 {
    let f = unsafe { me(this) };
    f.size = size as i64;
    f.changed(DISPID_FONT_SIZE);
    S_OK
}

unsafe fn put_bool(p: *mut i32, v: bool) -> u32 {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { *p = if v { -1 } else { 0 } };
    S_OK
}

unsafe extern "stdcall" fn get_bold(this: usize, o: *mut i32) -> u32 {
    unsafe { put_bool(o, me(this).bold()) }
}

unsafe extern "stdcall" fn put_bold(this: usize, v: i32) -> u32 {
    let f = unsafe { me(this) };
    f.weight = if v != 0 { 700 } else { 400 };
    f.changed(DISPID_FONT_BOLD);
    S_OK
}

unsafe extern "stdcall" fn get_italic(this: usize, o: *mut i32) -> u32 {
    unsafe { put_bool(o, me(this).italic) }
}

unsafe extern "stdcall" fn put_italic(this: usize, v: i32) -> u32 {
    let f = unsafe { me(this) };
    f.italic = v != 0;
    f.changed(DISPID_FONT_ITALIC);
    S_OK
}

unsafe extern "stdcall" fn get_underline(this: usize, o: *mut i32) -> u32 {
    unsafe { put_bool(o, me(this).underline) }
}

unsafe extern "stdcall" fn put_underline(this: usize, v: i32) -> u32 {
    let f = unsafe { me(this) };
    f.underline = v != 0;
    f.changed(DISPID_FONT_UNDER);
    S_OK
}

unsafe extern "stdcall" fn get_strike(this: usize, o: *mut i32) -> u32 {
    unsafe { put_bool(o, me(this).strike) }
}

unsafe extern "stdcall" fn put_strike(this: usize, v: i32) -> u32 {
    let f = unsafe { me(this) };
    f.strike = v != 0;
    f.changed(DISPID_FONT_STRIKE);
    S_OK
}

unsafe extern "stdcall" fn get_weight(this: usize, o: *mut i16) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = me(this).weight };
    S_OK
}

unsafe extern "stdcall" fn put_weight(this: usize, v: u32) -> u32 {
    let f = unsafe { me(this) };
    f.weight = v as i16;
    f.changed(DISPID_FONT_WEIGHT);
    S_OK
}

unsafe extern "stdcall" fn get_charset(this: usize, o: *mut i16) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = me(this).charset };
    S_OK
}

unsafe extern "stdcall" fn put_charset(this: usize, v: u32) -> u32 {
    let f = unsafe { me(this) };
    f.charset = v as i16;
    f.changed(DISPID_FONT_CHARSET);
    S_OK
}

unsafe extern "stdcall" fn get_hfont(this: usize, o: *mut usize) -> u32 {
    let h = unsafe { me(this) }.hfont();
    if h == 0 {
        return crate::E_FAIL;
    }
    unsafe { out(o, handle(h)) }
}

fn copy(f: &Font) -> usize {
    let c = Font {
        vtbl: FONT_VTBL.ptr(),
        disp_vtbl: DISP_VTBL.ptr(),
        cpc_vtbl: CPC_VTBL.ptr(),
        cp_vtbl: CP_VTBL.ptr(),
        refs: 1,
        name: f.name.clone(),
        size: f.size,
        weight: f.weight,
        charset: f.charset,
        italic: f.italic,
        underline: f.underline,
        strike: f.strike,
        ratio: f.ratio,
        hfont: 0,
        sinks: Vec::new(),
        next: 1,
    };
    new_font(c) as usize
}

unsafe extern "stdcall" fn clone(this: usize, o: *mut usize) -> u32 {
    unsafe { out(o, copy(me(this))) }
}

unsafe extern "stdcall" fn is_equal(this: usize, other: usize) -> u32 {
    if other == 0 {
        return E_POINTER;
    }
    let v = unsafe { *(other as *const *const usize) };
    if v != FONT_VTBL.ptr() {
        return S_FALSE;
    }
    let (a, b) = unsafe { (me(this), &*obj(other)) };
    let same = a.name == b.name
        && a.size == b.size
        && a.weight == b.weight
        && a.charset == b.charset
        && a.italic == b.italic
        && a.underline == b.underline
        && a.strike == b.strike;
    if same { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn set_ratio(this: usize, log: i32, him: i32) -> u32 {
    if log == 0 || him == 0 {
        return E_INVALIDARG;
    }
    let f = unsafe { me(this) };
    f.ratio = (log, him);
    f.drop_hfont();
    S_OK
}

unsafe extern "stdcall" fn query_tm(_this: usize, _tm: usize) -> u32 {
    E_NOTIMPL
}

extern "stdcall" fn hfont_ref(_this: usize, _h: u32) -> u32 {
    S_OK
}

thunk!(__f_query, f_query, 3);
thunk!(__f_addref, f_add_ref, 1);
thunk!(__f_release, f_release, 1);
thunk!(__get_name, get_name, 2);
thunk!(__put_name, put_name, 2);
thunk!(__get_size, get_size, 2);
thunk!(__put_size, put_size, 3);
thunk!(__get_bold, get_bold, 2);
thunk!(__put_bold, put_bold, 2);
thunk!(__get_italic, get_italic, 2);
thunk!(__put_italic, put_italic, 2);
thunk!(__get_underline, get_underline, 2);
thunk!(__put_underline, put_underline, 2);
thunk!(__get_strike, get_strike, 2);
thunk!(__put_strike, put_strike, 2);
thunk!(__get_weight, get_weight, 2);
thunk!(__put_weight, put_weight, 2);
thunk!(__get_charset, get_charset, 2);
thunk!(__put_charset, put_charset, 2);
thunk!(__get_hfont, get_hfont, 2);
thunk!(__clone, clone, 2);
thunk!(__is_equal, is_equal, 2);
thunk!(__set_ratio, set_ratio, 3);
thunk!(__query_tm, query_tm, 2);
thunk!(__hfont_ref, hfont_ref, 2);

static FONT_VTBL: Vtbl<27> = Vtbl([
    __f_query,
    __f_addref,
    __f_release,
    __get_name,
    __put_name,
    __get_size,
    __put_size,
    __get_bold,
    __put_bold,
    __get_italic,
    __put_italic,
    __get_underline,
    __put_underline,
    __get_strike,
    __put_strike,
    __get_weight,
    __put_weight,
    __get_charset,
    __put_charset,
    __get_hfont,
    __clone,
    __is_equal,
    __set_ratio,
    __query_tm,
    __hfont_ref,
    __hfont_ref,
    __hfont_ref, // SetHdc
]);

// ---- IFontDisp ----

unsafe extern "stdcall" fn d_count(_this: usize, n: *mut u32) -> u32 {
    if n.is_null() {
        return E_POINTER;
    }
    unsafe { *n = 0 };
    S_OK
}

unsafe extern "stdcall" fn d_typeinfo(_this: usize, _i: u32, _lcid: u32, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

const NAMES: [(&str, i32); 8] = [
    ("Name", DISPID_FONT_NAME),
    ("Size", DISPID_FONT_SIZE),
    ("Bold", DISPID_FONT_BOLD),
    ("Italic", DISPID_FONT_ITALIC),
    ("Underline", DISPID_FONT_UNDER),
    ("Strikethrough", DISPID_FONT_STRIKE),
    ("Weight", DISPID_FONT_WEIGHT),
    ("Charset", DISPID_FONT_CHARSET),
];

unsafe extern "stdcall" fn d_ids(_this: usize, _iid: usize, names: *const *const u16, n: u32, _lcid: u32, ids: *mut i32) -> u32 {
    if names.is_null() || ids.is_null() {
        return E_INVALIDARG;
    }
    let mut r = S_OK;
    for k in 0..n as usize {
        let s = unsafe { wstr(*names.add(k)) };
        let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
        let hit = (k == 0)
            .then(|| NAMES.iter().find(|(nm, _)| nm.len() == s.len() && nm.encode_utf16().zip(s).all(|(a, &b)| up(a) == up(b))))
            .flatten();
        unsafe { *ids.add(k) = hit.map_or(-1, |h| h.1) };
        if hit.is_none() {
            r = DISP_E_UNKNOWNNAME;
        }
    }
    r
}

/// A property's value as a VARIANT.
fn get_prop(f: &mut Font, id: i32, v: &mut Variant) -> u32 {
    let (vt, val): (u16, u64) = match id {
        DISPID_FONT_NAME => (VT_BSTR, bstr::from_slice(&f.name) as usize as u64),
        DISPID_FONT_SIZE => (VT_CY, f.size as u64),
        DISPID_FONT_BOLD => (VT_BOOL, if f.bold() { 0xffff } else { 0 }),
        DISPID_FONT_ITALIC => (VT_BOOL, if f.italic { 0xffff } else { 0 }),
        DISPID_FONT_UNDER => (VT_BOOL, if f.underline { 0xffff } else { 0 }),
        DISPID_FONT_STRIKE => (VT_BOOL, if f.strike { 0xffff } else { 0 }),
        DISPID_FONT_WEIGHT => (VT_I2, f.weight as u16 as u64),
        DISPID_FONT_CHARSET => (VT_I2, f.charset as u16 as u64),
        _ => return DISP_E_MEMBERNOTFOUND,
    };
    v.vt = vt;
    v.val = val;
    S_OK
}

/// Set a property from a VARIANT (changed to the property's type).
fn put_prop(f: &mut Font, id: i32, src: &Variant) -> u32 {
    let vt = match id {
        DISPID_FONT_NAME => VT_BSTR,
        DISPID_FONT_SIZE => VT_CY,
        DISPID_FONT_WEIGHT | DISPID_FONT_CHARSET => VT_I2,
        DISPID_FONT_BOLD | DISPID_FONT_ITALIC | DISPID_FONT_UNDER | DISPID_FONT_STRIKE => VT_BOOL,
        _ => return DISP_E_MEMBERNOTFOUND,
    };
    let mut v = Variant { vt: 0, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    unsafe { VariantInit(&mut v) };
    let r = unsafe { VariantChangeType(&mut v, src, 0, vt as u32) };
    if r != S_OK {
        return r;
    }
    let b = v.val as u16 != 0;
    match id {
        DISPID_FONT_NAME => {
            let p = v.val as usize as *const u16;
            f.name = if p.is_null() { Vec::new() } else { unsafe { bstr::chars(p) }.to_vec() };
        }
        DISPID_FONT_SIZE => f.size = v.val as i64,
        DISPID_FONT_WEIGHT => f.weight = v.val as u16 as i16,
        DISPID_FONT_CHARSET => f.charset = v.val as u16 as i16,
        DISPID_FONT_BOLD => f.weight = if b { 700 } else { 400 },
        DISPID_FONT_ITALIC => f.italic = b,
        DISPID_FONT_UNDER => f.underline = b,
        _ => f.strike = b,
    }
    unsafe { VariantClear(&mut v) };
    f.changed(id);
    S_OK
}

unsafe extern "stdcall" fn d_invoke(
    this: usize,
    id: i32,
    _iid: usize,
    _lcid: u32,
    flags: u32,
    dp: *const crate::invoke::DispParams,
    res: *mut Variant,
    _ei: usize,
    _argerr: usize,
) -> u32 {
    let f = unsafe { me(this) };
    if flags & 0xc != 0 {
        // DISPATCH_PROPERTYPUT(REF): the last argument (rgvarg[0]).
        if dp.is_null() || unsafe { (*dp).count } < 1 {
            return DISP_E_BADPARAMCOUNT;
        }
        let args = unsafe { (*dp).args } as *const Variant;
        return put_prop(f, id, unsafe { &*args });
    }
    let mut v = Variant { vt: 0, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    let r = get_prop(f, id, &mut v);
    if r == S_OK && !res.is_null() {
        unsafe { *res = v };
    } else if r == S_OK {
        unsafe { VariantClear(&mut v) };
    }
    r
}

thunk!(__d_count, d_count, 2);
thunk!(__d_typeinfo, d_typeinfo, 4);
thunk!(__d_ids, d_ids, 6);
thunk!(__d_invoke, d_invoke, 9);

static DISP_VTBL: Vtbl<7> = Vtbl([__f_query, __f_addref, __f_release, __d_count, __d_typeinfo, __d_ids, __d_invoke]);

// ---- IConnectionPointContainer, IConnectionPoint ----

unsafe extern "stdcall" fn cpc_enum(_this: usize, o: *mut usize) -> u32 {
    if !o.is_null() {
        unsafe { *o = 0 };
    }
    E_NOTIMPL
}

unsafe extern "stdcall" fn cpc_find(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if iid.is_null() || o.is_null() {
        return E_POINTER;
    }
    if unsafe { *iid } != IID_IPROPERTYNOTIFYSINK {
        unsafe { *o = 0 };
        return CONNECT_E_NOCONNECTION;
    }
    let f = unsafe { me(this) };
    f.refs += 1;
    unsafe { out(o, f.ptr(3 * PTR)) }
}

unsafe extern "stdcall" fn cp_query(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g != IID_IUNKNOWN && *g != IID_ICONNECTIONPOINT {
        unsafe { *o = 0 };
        return E_NOINTERFACE;
    }
    let f = unsafe { me(this) };
    f.refs += 1;
    unsafe { out(o, this) }
}

unsafe extern "stdcall" fn cp_iid(_this: usize, o: *mut Guid) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = IID_IPROPERTYNOTIFYSINK };
    S_OK
}

unsafe extern "stdcall" fn cp_container(this: usize, o: *mut usize) -> u32 {
    let f = unsafe { me(this) };
    f.refs += 1;
    unsafe { out(o, f.ptr(2 * PTR)) }
}

unsafe extern "stdcall" fn cp_advise(this: usize, unk: usize, cookie: *mut u32) -> u32 {
    if unk == 0 || cookie.is_null() {
        return E_POINTER;
    }
    let s = unsafe { crate::query(unk, &IID_IPROPERTYNOTIFYSINK) };
    if s == 0 {
        return CONNECT_E_CANNOTCONNECT;
    }
    let f = unsafe { me(this) };
    let c = f.next;
    f.next += 1;
    f.sinks.push((c, s));
    unsafe { *cookie = c };
    S_OK
}

unsafe extern "stdcall" fn cp_unadvise(this: usize, cookie: u32) -> u32 {
    let f = unsafe { me(this) };
    match f.sinks.iter().position(|s| s.0 == cookie) {
        Some(i) => {
            let (_, s) = f.sinks.remove(i);
            unsafe { call_method(s, 2, &[]) };
            S_OK
        }
        None => CONNECT_E_NOCONNECTION,
    }
}

thunk!(__cpc_enum, cpc_enum, 2);
thunk!(__cpc_find, cpc_find, 3);
thunk!(__cp_query, cp_query, 3);
thunk!(__cp_iid, cp_iid, 2);
thunk!(__cp_container, cp_container, 2);
thunk!(__cp_advise, cp_advise, 3);
thunk!(__cp_unadvise, cp_unadvise, 2);
thunk!(__cp_enum, cpc_enum, 2);

static CPC_VTBL: Vtbl<5> = Vtbl([__f_query, __f_addref, __f_release, __cpc_enum, __cpc_find]);
static CP_VTBL: Vtbl<8> = Vtbl([__cp_query, __f_addref, __f_release, __cp_iid, __cp_container, __cp_advise, __cp_unadvise, __cp_enum]);

/// OleCreateFontIndirect: a font object from a FONTDESC.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateFontIndirect(fd: *const u8, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    let mut f = Font {
        vtbl: FONT_VTBL.ptr(),
        disp_vtbl: DISP_VTBL.ptr(),
        cpc_vtbl: CPC_VTBL.ptr(),
        cp_vtbl: CP_VTBL.ptr(),
        refs: 1,
        name: "MS Sans Serif".encode_utf16().collect(),
        size: 80000,
        weight: 400,
        charset: 0,
        italic: false,
        underline: false,
        strike: false,
        ratio: (0, 0),
        hfont: 0,
        sinks: Vec::new(),
        next: 1,
    };
    if !fd.is_null() {
        unsafe {
            let r32 = |k: usize| (fd.add(k) as *const u32).read_unaligned();
            let name = *(fd.add(PTR) as *const *const u16);
            if !name.is_null() {
                f.name = wstr(name).to_vec();
            }
            // (cbSizeofstruct and lpstrName take a pointer's size each.)
            let r32 = |k: usize| r32(k + 2 * PTR - 8);
            let fd = fd.add(2 * PTR - 8);
            f.size = (fd.add(8) as *const i64).read_unaligned();
            f.weight = (fd.add(16) as *const i16).read_unaligned();
            f.charset = (fd.add(18) as *const i16).read_unaligned();
            f.italic = r32(20) != 0;
            f.underline = r32(24) != 0;
            f.strike = r32(28) != 0;
        }
    }
    let p = new_font(f) as usize;
    let r = unsafe { f_query(p, if iid.is_null() { &IID_IFONT } else { iid }, o) };
    unsafe { f_release(p) };
    r
}
