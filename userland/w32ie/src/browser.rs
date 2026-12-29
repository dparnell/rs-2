//! The WebBrowser control: one object with the interfaces an ActiveX
//! container asks of it, each a vtable at its own offset.
//!
//! | Offset (Win32; twice that in Win64) | Interface |
//! | --- | --- |
//! | 0 | IWebBrowser2 (IWebBrowserApp, IWebBrowser, IDispatch, IUnknown) |
//! | 4 | IOleObject |
//! | 8 | IOleInPlaceObject (IOleWindow) |
//! | 12 | IOleInPlaceActiveObject |
//! | 16 | IViewObject2 (IViewObject) |
//! | 20 | IPersistStreamInit (IPersist) |
//! | 24 | IOleControl |
//! | 28 | IConnectionPointContainer |
//! | 32 | IProvideClassInfo2 (IProvideClassInfo) |
//! | 36 | the connection point of DWebBrowserEvents2 |
//! | 40 | the connection point of DWebBrowserEvents (accepts sinks, never calls them) |
//! | 44 | IPersistPropertyBag |
//!
//! The page itself is WebRS2's (view.rs); events come from there.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;
use crate::view;
use crate::{com_thunks, handle, log, PTR};

pub const OFF_OLE: usize = PTR;
pub const OFF_IPO: usize = 2 * PTR;
pub const OFF_IPAO: usize = 3 * PTR;
pub const OFF_VIEW: usize = 4 * PTR;
pub const OFF_PSI: usize = 5 * PTR;
pub const OFF_CTL: usize = 6 * PTR;
pub const OFF_CPC: usize = 7 * PTR;
pub const OFF_PCI: usize = 8 * PTR;
pub const OFF_CP2: usize = 9 * PTR;
pub const OFF_CP1: usize = 10 * PTR;
pub const OFF_PBAG: usize = 11 * PTR;
pub const OFF_PSTG: usize = 12 * PTR;

#[repr(C)]
pub struct Browser {
    vtbls: [*const Fp; 13],
    refs: AtomicU32,
    st: UnsafeCell<State>,
}

pub const READYSTATE_LOADING: i32 = 1;
pub const READYSTATE_COMPLETE: i32 = 4;

#[derive(Default)]
pub struct State {
    pub site: Option<Ref>,
    pub ipsite: Option<Ref>,
    /// The in-place frame while UI-active (SetActiveObject).
    pub frame: Option<Ref>,
    pub ui_active: bool,
    pub view: view::View,
    pub url: Wide,
    pub title: Wide,
    pub status: Wide,
    pub busy: bool,
    pub ready: i32,
    pub back: bool,
    pub forward: bool,
    /// BeforeNavigate2 already fired for this many navigations asked of
    /// WebRS2 (its `begin` for them fires nothing more).
    pub fired: u32,
    /// Boolean and integer properties by DISPID.
    pub props: Vec<(i32, i32)>,
    /// PutProperty's.
    pub named: Vec<(Wide, Variant)>,
    /// Event sinks: (cookie, sink, of DWebBrowserEvents2).
    pub sinks: Vec<(u32, Ref, bool)>,
    pub next_cookie: u32,
    /// HIMETRIC.
    pub extent: (i32, i32),
    /// Pages of HTML from the program sent to WebRS2 whose loading fires no
    /// events.
    pub quiet: u32,
    /// The document object (document.rs), with a reference of ours.
    pub doc: usize,
    /// ICustomDoc::SetUIHandler's, before the site's own.
    pub ui_handler: Option<Ref>,
    /// The page's objects the program holds (dom.rs).
    pub dom: crate::dom::DomState,
}

impl Browser {
    pub fn st(&self) -> &mut State {
        unsafe { &mut *self.st.get() }
    }
    pub fn unk(&self) -> usize {
        self as *const Browser as usize
    }
}

/// The object `this` (an interface pointer at `off`) belongs to.
pub fn obj<'a>(this: usize, off: usize) -> &'a Browser {
    unsafe { &*((this - off) as *const Browser) }
}

pub fn new() -> usize {
    let b = Box::new(Browser {
        vtbls: [
            WB_VTBL.0.as_ptr(),
            OLE_VTBL.0.as_ptr(),
            IPO_VTBL.0.as_ptr(),
            IPAO_VTBL.0.as_ptr(),
            VIEW_VTBL.0.as_ptr(),
            PSI_VTBL.0.as_ptr(),
            CTL_VTBL.0.as_ptr(),
            CPC_VTBL.0.as_ptr(),
            PCI_VTBL.0.as_ptr(),
            CP2_VTBL.0.as_ptr(),
            CP1_VTBL.0.as_ptr(),
            PBAG_VTBL.0.as_ptr(),
            PSTG_VTBL.0.as_ptr(),
        ],
        refs: AtomicU32::new(1),
        st: UnsafeCell::new(State { next_cookie: 1, extent: (13229, 7938), props: alloc::vec![(402, -1), (403, -1), (405, 1), (406, -1), (553, -1), (556, -1)], ..Default::default() }),
    });
    Box::into_raw(b) as usize
}

// ---- IUnknown ----

fn qi(b: &Browser, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let g = guid_at(iid);
    let off = if [IID_IUNKNOWN, IID_IDISPATCH, IID_IWEBBROWSER, IID_IWEBBROWSERAPP, IID_IWEBBROWSER2].contains(&g) {
        0
    } else if g == IID_IOLEOBJECT {
        OFF_OLE
    } else if g == IID_IOLEWINDOW || g == IID_IOLEINPLACEOBJECT {
        OFF_IPO
    } else if g == IID_IOLEINPLACEACTIVEOBJECT {
        OFF_IPAO
    } else if g == IID_IVIEWOBJECT || g == IID_IVIEWOBJECT2 {
        OFF_VIEW
    } else if g == IID_IPERSIST || g == IID_IPERSISTSTREAMINIT {
        OFF_PSI
    } else if g == IID_IOLECONTROL {
        OFF_CTL
    } else if g == IID_ICONNECTIONPOINTCONTAINER {
        OFF_CPC
    } else if g == IID_IPROVIDECLASSINFO || g == IID_IPROVIDECLASSINFO2 {
        OFF_PCI
    } else if g == IID_IPERSISTPROPERTYBAG {
        OFF_PBAG
    } else if g == IID_IPERSISTSTORAGE {
        OFF_PSTG
    } else {
        log!("QueryInterface {}: no", crate::guid_str(&g));
        put(out, 0);
        return E_NOINTERFACE;
    };
    b.refs.fetch_add(1, Ordering::SeqCst);
    put(out, b.unk() + off);
    S_OK
}

fn add(b: &Browser) -> u32 {
    b.refs.fetch_add(1, Ordering::SeqCst) + 1
}

fn rel(b: &Browser) -> u32 {
    let n = b.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        // Kept alive while it lets go of everything.
        b.refs.store(1, Ordering::SeqCst);
        view::close(b);
        crate::document::detach(b);
        let st = b.st();
        st.ui_handler = None;
        st.sinks.clear();
        st.frame = None;
        st.ipsite = None;
        st.site = None;
        for (_, v) in st.named.iter_mut() {
            unsafe { VariantClear(v) };
        }
        drop(unsafe { Box::from_raw(b as *const Browser as *mut Browser) });
    }
    n
}

macro_rules! unknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "C" fn $qi(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
            qi(obj(this, $off), iid, out)
        }
        unsafe extern "C" fn $ar(this: usize) -> u32 {
            add(obj(this, $off))
        }
        unsafe extern "C" fn $rel(this: usize) -> u32 {
            rel(obj(this, $off))
        }
    };
}

unknown!(wb_qi, wb_ar, wb_rel, 0);
unknown!(ole_qi, ole_ar, ole_rel, OFF_OLE);
unknown!(ipo_qi, ipo_ar, ipo_rel, OFF_IPO);
unknown!(ipao_qi, ipao_ar, ipao_rel, OFF_IPAO);
unknown!(view_qi, view_ar, view_rel, OFF_VIEW);
unknown!(psi_qi, psi_ar, psi_rel, OFF_PSI);
unknown!(ctl_qi, ctl_ar, ctl_rel, OFF_CTL);
unknown!(cpc_qi, cpc_ar, cpc_rel, OFF_CPC);
unknown!(pci_qi, pci_ar, pci_rel, OFF_PCI);
unknown!(pbag_qi, pbag_ar, pbag_rel, OFF_PBAG);
unknown!(pstg_qi, pstg_ar, pstg_rel, OFF_PSTG);

/// Results that need nothing: S_OK, E_NOTIMPL, S_FALSE with the bytes of
/// arguments (`this` included) a thunk pops.
unsafe extern "C" fn ok() -> u32 {
    S_OK
}
unsafe extern "C" fn notimpl() -> u32 {
    E_NOTIMPL
}
unsafe extern "C" fn sfalse() -> u32 {
    S_FALSE
}

// ---- Events ----

pub const DISPATCH_METHOD: u16 = 1;
pub const DISPATCH_PROPERTYPUT: u16 = 4;

#[repr(C)]
pub struct DispParams {
    pub args: *mut Variant,
    pub named: *mut i32,
    pub n: u32,
    pub n_named: u32,
}

/// Fire DWebBrowserEvents2's `dispid` with `args` (first to last).
pub fn fire(b: &Browser, dispid: i32, args: &[Variant]) {
    let sinks: Vec<Ref> = b.st().sinks.iter().filter(|s| s.2).map(|s| s.1.clone()).collect();
    if sinks.is_empty() {
        return;
    }
    log!("event {dispid}");
    let mut rev: Vec<Variant> = args.iter().rev().copied().collect();
    let mut dp = DispParams { args: rev.as_mut_ptr(), named: core::ptr::null_mut(), n: rev.len() as u32, n_named: 0 };
    for s in sinks {
        call(s.get(), 6, &[dispid as u32 as usize, &IID_NULL as *const Guid as usize, 0, DISPATCH_METHOD as usize, &mut dp as *mut DispParams as usize, 0, 0, 0]);
    }
}

/// BeforeNavigate2: whether the container lets it go to `url`.
pub fn before_navigate(b: &Browser, url: &[u16]) -> bool {
    let mut u = Variant::str(url);
    let mut flags = Variant::of(VT_I4, 0);
    let mut frame = Variant::str(&[]);
    let mut post = Variant::default();
    let mut headers = Variant::str(&[]);
    let mut cancel: u16 = 0;
    let byref = |v: &mut Variant| Variant::of(VT_VARIANT | VT_BYREF, v as *mut Variant as usize);
    let args = [
        Variant::of(VT_DISPATCH, b.unk()),
        byref(&mut u),
        byref(&mut flags),
        byref(&mut frame),
        byref(&mut post),
        byref(&mut headers),
        Variant::of(VT_BOOL | VT_BYREF, &mut cancel as *mut u16 as usize),
    ];
    fire(b, 250, &args);
    unsafe {
        VariantClear(&mut u);
        VariantClear(&mut flags);
        VariantClear(&mut frame);
        VariantClear(&mut post);
        VariantClear(&mut headers);
    }
    cancel == 0
}

/// An event whose arguments are the browser and a URL (NavigateComplete2,
/// DocumentComplete).
pub fn fire_url(b: &Browser, dispid: i32, url: &[u16]) {
    let mut u = Variant::str(url);
    fire(b, dispid, &[Variant::of(VT_DISPATCH, b.unk()), Variant::of(VT_VARIANT | VT_BYREF, &mut u as *mut Variant as usize)]);
    unsafe { VariantClear(&mut u) };
}

pub fn fire_text(b: &Browser, dispid: i32, s: &[u16]) {
    let mut v = Variant::str(s);
    fire(b, dispid, &[v]);
    unsafe { VariantClear(&mut v) };
}

// ---- Navigation ----

/// Navigate and Navigate2: BeforeNavigate2, then WebRS2.
/// `res://C:\\DIR\\X.DLL/NAME`: the module's path in the URL's host
/// percent-encoded (res://C%3A%5CDIR%5CX.DLL/NAME), so that it is a URL.
fn res_url(url: Wide) -> Wide {
    let s = show(&url);
    if !s.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("res://")) {
        return url;
    }
    let rest = &s[6..];
    let lower = rest.to_ascii_lowercase();
    let Some(end) = [".dll/", ".exe/", ".ocx/", ".cpl/", ".mui/"].iter().filter_map(|e| lower.find(e)).min().map(|i| i + 4) else { return url };
    let module = &rest[..end];
    if !module.contains([':', '\\', '/']) {
        return url;
    }
    let mut o = alloc::string::String::from("res://");
    for c in module.chars() {
        match c {
            ':' => o.push_str("%3A"),
            '\\' => o.push_str("%5C"),
            '/' => o.push_str("%2F"),
            ' ' => o.push_str("%20"),
            c => o.push(c),
        }
    }
    o.push_str(&rest[end..]);
    w(&o)
}

/// A file's path as a URL, as Internet Explorer takes one (D:\TMP\A.HTM is
/// file:///D:/TMP/A.HTM, \\server\share\A.HTM file://server/share/A.HTM).
fn file_url(url: Wide) -> Wide {
    let url = res_url(url);
    let letter = url.len() >= 2 && (url[0] as u8 as char).is_ascii_alphabetic() && url[0] < 0x80 && url[1] == b':' as u16;
    let drive = letter && (url.len() == 2 || url[2] == b'\\' as u16 || url[2] == b'/' as u16);
    let unc = url.len() > 2 && url[0] == b'\\' as u16 && url[1] == b'\\' as u16;
    if !drive && !unc {
        return url;
    }
    let (head, rest) = if drive { ("file:///", &url[..]) } else { ("file://", &url[2..]) };
    let mut out: Wide = head.encode_utf16().collect();
    out.extend(rest.iter().map(|&c| if c == b'\\' as u16 { b'/' as u16 } else { c }));
    out
}

/// Navigate as Navigate does (the document's URL property).
pub fn navigate_to(b: &Browser, url: Wide) -> u32 {
    navigate(b, url)
}

fn navigate(b: &Browser, url: Wide) -> u32 {
    let url = file_url(url);
    log!("Navigate {}", show(&url));
    if url.is_empty() {
        return E_INVALIDARG;
    }
    if !before_navigate(b, &url) {
        return S_OK;
    }
    let st = b.st();
    st.busy = true;
    st.ready = READYSTATE_LOADING;
    st.fired += 1;
    view::send(b, &["nav", &show(&url)]);
    S_OK
}

// ---- IDispatch and IWebBrowser2 ----

unsafe extern "C" fn type_info_count(_this: usize, n: *mut u32) -> u32 {
    put32(n, 0);
    S_OK
}

/// (name, DISPID) of IWebBrowser2's members.
const NAMES: &[(&str, i32)] = &[
    ("GoBack", 100), ("GoForward", 101), ("GoHome", 102), ("GoSearch", 103), ("Navigate", 104),
    ("Refresh", -550), ("Refresh2", 105), ("Stop", 106), ("Application", 200), ("Parent", 201),
    ("Container", 202), ("Document", 203), ("TopLevelContainer", 204), ("Type", 205), ("Left", 206),
    ("Top", 207), ("Width", 208), ("Height", 209), ("LocationName", 210), ("LocationURL", 211),
    ("Busy", 212), ("Quit", 300), ("ClientToWindow", 301), ("PutProperty", 302), ("GetProperty", 303),
    ("Name", 0), ("HWND", -515), ("FullName", 400), ("Path", 401), ("Visible", 402),
    ("StatusBar", 403), ("StatusText", 404), ("ToolBar", 405), ("MenuBar", 406), ("FullScreen", 407),
    ("Navigate2", 500), ("QueryStatusWB", 501), ("ExecWB", 502), ("ShowBrowserBar", 503),
    ("ReadyState", -525), ("Offline", 550), ("Silent", 551), ("RegisterAsBrowser", 552),
    ("RegisterAsDropTarget", 553), ("TheaterMode", 554), ("AddressBar", 555), ("Resizable", 556),
];

unsafe extern "C" fn ids_of_names(_this: usize, _iid: usize, names: *const usize, n: u32, _lcid: u32, ids: *mut i32) -> u32 {
    if names.is_null() || ids.is_null() {
        return E_POINTER;
    }
    let mut r = S_OK;
    for i in 0..n as usize {
        let name = wide(unsafe { *names.add(i) });
        let id = if i == 0 {
            NAMES.iter().find(|(s, _)| s.len() == name.len() && s.encode_utf16().zip(&name).all(|(a, &b)| a < 128 && b < 128 && (a as u8).eq_ignore_ascii_case(&(b as u8)))).map(|e| e.1)
        } else {
            None
        };
        unsafe { *ids.add(i) = id.unwrap_or(-1) };
        if id.is_none() {
            log!("GetIDsOfNames {}: unknown", show(&name));
            r = DISP_E_UNKNOWNNAME;
        }
    }
    r
}

const DISPID_PROPERTYPUT: i32 = -3;

unsafe extern "C" fn invoke(this: usize, id: i32, _iid: usize, _lcid: u32, flags: u32, dp: *const DispParams, result: *mut Variant, _ex: usize, _arg_err: usize) -> u32 {
    let b = obj(this, 0);
    let (args, n) = if dp.is_null() { (core::ptr::null(), 0) } else { unsafe { ((*dp).args as *const Variant, (*dp).n as usize) } };
    let n_named = if dp.is_null() { 0 } else { unsafe { (*dp).n_named } };
    // Argument i, first to last (none: null).
    let arg = |i: usize| if i < n { unsafe { args.add(n - 1 - i) } } else { core::ptr::null() };
    let flags = flags as u16;
    log!("Invoke {id} {flags}");
    let named0 = if n_named >= 1 { unsafe { *(*dp).named } } else { 0 };
    if flags & DISPATCH_PROPERTYPUT != 0 && n_named == 1 && named0 == DISPID_PROPERTYPUT && n >= 1 {
        let v = args;
        return match id {
            206..=209 => var_i32(v).map_or(E_INVALIDARG, |x| pos_put(b, id, x)),
            404 => var_text(v).map_or(E_INVALIDARG, |s| {
                b.st().status = s;
                S_OK
            }),
            402 | 403 | 406 | 407 | 550..=556 => var_bool(v).map_or(E_INVALIDARG, |x| prop_put(b, id, if x { -1 } else { 0 })),
            405 => var_i32(v).map_or(E_INVALIDARG, |x| prop_put(b, id, x)),
            _ => DISP_E_MEMBERNOTFOUND,
        };
    }
    let mut out = Variant::default();
    let r = match id {
        100 => unsafe { go_back(this) },
        101 => unsafe { go_forward(this) },
        102 => unsafe { go_home(this) },
        103 => S_OK,
        104 | 500 => match var_text(arg(0)) {
            Some(u) => navigate(b, u),
            None => DISP_E_PARAMNOTOPTIONAL,
        },
        -550 | 105 => unsafe { refresh(this) },
        106 => unsafe { stop(this) },
        300 => S_OK,
        302 => match var_text(arg(0)) {
            Some(name) if !arg(1).is_null() => {
                let mut v = Variant::default();
                unsafe { VariantCopy(&mut v, arg(1)) };
                named_put(b, name, v);
                S_OK
            }
            _ => DISP_E_PARAMNOTOPTIONAL,
        },
        303 => match var_text(arg(0)) {
            Some(name) => named_get(b, &name, &mut out),
            None => DISP_E_PARAMNOTOPTIONAL,
        },
        501 => {
            out = Variant::of(VT_I4, 0);
            S_OK
        }
        502 | 503 | 301 => E_NOTIMPL,
        200 | 201 => {
            add(b);
            out = Variant::of(VT_DISPATCH, b.unk());
            S_OK
        }
        202 => {
            out = Variant::of(VT_DISPATCH, 0);
            S_OK
        }
        203 => {
            out = Variant::of(VT_DISPATCH, document(b));
            S_OK
        }
        205 => {
            out = Variant::str(&w("HTML Document"));
            S_OK
        }
        206..=209 => {
            out = Variant::i4(pos_get(b, id));
            S_OK
        }
        210 => {
            out = Variant::str(&b.st().title);
            S_OK
        }
        211 => {
            out = Variant::str(&b.st().url);
            S_OK
        }
        212 => {
            out = Variant::bool(b.st().busy);
            S_OK
        }
        0 => {
            out = Variant::str(&w(NAME));
            S_OK
        }
        -515 => {
            out = Variant::of(VT_I4, b.st().view.hwnd as usize);
            S_OK
        }
        400 => {
            out = Variant::str(&w(FULL_NAME));
            S_OK
        }
        401 => {
            out = Variant::str(&w(PATH));
            S_OK
        }
        404 => {
            out = Variant::str(&b.st().status);
            S_OK
        }
        -525 => {
            out = Variant::i4(b.st().ready);
            S_OK
        }
        204 => {
            out = Variant::bool(true);
            S_OK
        }
        405 => {
            out = Variant::i4(prop_get(b, id));
            S_OK
        }
        402 | 403 | 406 | 407 | 550..=556 => {
            out = Variant::bool(prop_get(b, id) != 0);
            S_OK
        }
        _ => DISP_E_MEMBERNOTFOUND,
    };
    put_var(result, out);
    r
}

const NAME: &str = "Microsoft Web Browser Control";
const FULL_NAME: &str = "C:\\Program Files\\Internet Explorer\\IEXPLORE.EXE";
const PATH: &str = "C:\\Program Files\\Internet Explorer\\";

fn prop_get(b: &Browser, id: i32) -> i32 {
    b.st().props.iter().find(|p| p.0 == id).map_or(0, |p| p.1)
}

fn prop_put(b: &Browser, id: i32, v: i32) -> u32 {
    let st = b.st();
    match st.props.iter_mut().find(|p| p.0 == id) {
        Some(p) => p.1 = v,
        None => st.props.push((id, v)),
    }
    if id == 402 {
        view::show(b, v != 0);
        fire(b, 254, &[Variant::bool(v != 0)]);
    }
    S_OK
}

fn named_put(b: &Browser, name: Wide, v: Variant) {
    let st = b.st();
    if let Some(p) = st.named.iter_mut().find(|p| p.0 == name) {
        unsafe { VariantClear(&mut p.1) };
        p.1 = v;
    } else {
        st.named.push((name, v));
    }
}

fn named_get(b: &Browser, name: &[u16], out: &mut Variant) -> u32 {
    if let Some(p) = b.st().named.iter().find(|p| p.0 == name) {
        unsafe { VariantCopy(out, &p.1) };
    }
    S_OK
}

/// Left, Top, Width, Height (206 to 209): the window's, in its parent.
fn pos_get(b: &Browser, id: i32) -> i32 {
    let r = view::rect(b);
    match id {
        206 => r[0],
        207 => r[1],
        208 => r[2] - r[0],
        _ => r[3] - r[1],
    }
}

fn pos_put(b: &Browser, id: i32, v: i32) -> u32 {
    let mut r = view::rect(b);
    match id {
        206 => {
            r[2] += v - r[0];
            r[0] = v;
        }
        207 => {
            r[3] += v - r[1];
            r[1] = v;
        }
        208 => r[2] = r[0] + v,
        _ => r[3] = r[1] + v,
    }
    view::place(b, r);
    S_OK
}

unsafe extern "C" fn go_back(this: usize) -> u32 {
    let b = obj(this, 0);
    if !b.st().back {
        return E_FAIL;
    }
    view::send(b, &["back"]);
    S_OK
}

unsafe extern "C" fn go_forward(this: usize) -> u32 {
    let b = obj(this, 0);
    if !b.st().forward {
        return E_FAIL;
    }
    view::send(b, &["forward"]);
    S_OK
}

unsafe extern "C" fn go_home(this: usize) -> u32 {
    navigate(obj(this, 0), w("about:home"))
}

unsafe extern "C" fn wb_navigate(this: usize, url: usize, _flags: usize, _target: usize, _post: usize, _headers: usize) -> u32 {
    navigate(obj(this, 0), bstr_text(url))
}

unsafe extern "C" fn wb_navigate2(this: usize, url: *const Variant, _flags: usize, _target: usize, _post: usize, _headers: usize) -> u32 {
    match var_text(url) {
        Some(u) => navigate(obj(this, 0), u),
        None => E_INVALIDARG,
    }
}

unsafe extern "C" fn refresh(this: usize) -> u32 {
    let b = obj(this, 0);
    if !b.st().url.is_empty() {
        view::send(b, &["reload"]);
    }
    S_OK
}

unsafe extern "C" fn refresh2(this: usize, _level: u32) -> u32 {
    unsafe { refresh(this) }
}

unsafe extern "C" fn stop(this: usize) -> u32 {
    view::send(obj(this, 0), &["stop"]);
    S_OK
}

unsafe extern "C" fn get_self(this: usize, out: *mut usize) -> u32 {
    let b = obj(this, 0);
    add(b);
    put(out, b.unk());
    S_OK
}

/// The document: none before the first page (as Internet Explorer's).
fn document(b: &Browser) -> usize {
    let st = b.st();
    if st.url.is_empty() && st.fired == 0 && st.quiet == 0 && st.doc == 0 && !st.busy {
        return 0;
    }
    crate::document::get(b)
}

unsafe extern "C" fn get_document(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, document(obj(this, 0)));
    S_OK
}

unsafe extern "C" fn get_null(_this: usize, out: *mut usize) -> u32 {
    put(out, 0);
    S_OK
}

unsafe extern "C" fn get_true(_this: usize, out: *mut u16) -> u32 {
    put16(out, 0xFFFF);
    S_OK
}

unsafe extern "C" fn get_type(_this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&w("HTML Document")));
    S_OK
}

macro_rules! pos_prop {
    ($get:ident, $put:ident, $id:expr) => {
        unsafe extern "C" fn $get(this: usize, out: *mut u32) -> u32 {
            put32(out, pos_get(obj(this, 0), $id) as u32);
            S_OK
        }
        unsafe extern "C" fn $put(this: usize, v: i32) -> u32 {
            pos_put(obj(this, 0), $id, v)
        }
    };
}

pos_prop!(get_left, put_left, 206);
pos_prop!(get_top, put_top, 207);
pos_prop!(get_width, put_width, 208);
pos_prop!(get_height, put_height, 209);

unsafe extern "C" fn get_location_name(this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&obj(this, 0).st().title));
    S_OK
}

unsafe extern "C" fn get_location_url(this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&obj(this, 0).st().url));
    S_OK
}

unsafe extern "C" fn get_busy(this: usize, out: *mut u16) -> u32 {
    put16(out, if obj(this, 0).st().busy { 0xFFFF } else { 0 });
    S_OK
}

unsafe extern "C" fn client_to_window(_this: usize, _cx: usize, _cy: usize) -> u32 {
    S_OK
}

unsafe extern "C" fn put_property(this: usize, name: usize, v: Variant) -> u32 {
    let mut c = Variant::default();
    unsafe { VariantCopy(&mut c, &v) };
    named_put(obj(this, 0), bstr_text(name), c);
    S_OK
}

unsafe extern "C" fn get_property(this: usize, name: usize, out: *mut Variant) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let mut v = Variant::default();
    let r = named_get(obj(this, 0), &bstr_text(name), &mut v);
    unsafe { out.write_unaligned(v) };
    r
}

unsafe extern "C" fn get_name(_this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&w(NAME)));
    S_OK
}

unsafe extern "C" fn get_hwnd(this: usize, out: *mut usize) -> u32 {
    put(out, handle(obj(this, 0).st().view.hwnd));
    S_OK
}

unsafe extern "C" fn get_full_name(_this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&w(FULL_NAME)));
    S_OK
}

unsafe extern "C" fn get_path(_this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&w(PATH)));
    S_OK
}

macro_rules! bool_prop {
    ($get:ident, $put:ident, $id:expr) => {
        unsafe extern "C" fn $get(this: usize, out: *mut u16) -> u32 {
            put16(out, prop_get(obj(this, 0), $id) as u16);
            S_OK
        }
        unsafe extern "C" fn $put(this: usize, v: u32) -> u32 {
            prop_put(obj(this, 0), $id, if v as u16 != 0 { -1 } else { 0 })
        }
    };
}

bool_prop!(get_visible, put_visible, 402);
bool_prop!(get_status_bar, put_status_bar, 403);
bool_prop!(get_menu_bar, put_menu_bar, 406);
bool_prop!(get_full_screen, put_full_screen, 407);
bool_prop!(get_offline, put_offline, 550);
bool_prop!(get_silent, put_silent, 551);
bool_prop!(get_reg_browser, put_reg_browser, 552);
bool_prop!(get_reg_drop, put_reg_drop, 553);
bool_prop!(get_theater, put_theater, 554);
bool_prop!(get_address_bar, put_address_bar, 555);
bool_prop!(get_resizable, put_resizable, 556);

unsafe extern "C" fn get_tool_bar(this: usize, out: *mut u32) -> u32 {
    put32(out, prop_get(obj(this, 0), 405) as u32);
    S_OK
}

unsafe extern "C" fn put_tool_bar(this: usize, v: i32) -> u32 {
    prop_put(obj(this, 0), 405, v)
}

unsafe extern "C" fn get_status_text(this: usize, out: *mut usize) -> u32 {
    put(out, bstr(&obj(this, 0).st().status));
    S_OK
}

unsafe extern "C" fn put_status_text(this: usize, s: usize) -> u32 {
    obj(this, 0).st().status = bstr_text(s);
    S_OK
}

unsafe extern "C" fn query_status_wb(_this: usize, _cmd: u32, f: *mut u32) -> u32 {
    put32(f, 0);
    S_OK
}

unsafe extern "C" fn exec_wb(_this: usize, _cmd: u32, _opt: u32, _in: usize, _out: usize) -> u32 {
    0x8004_0100 // OLECMDERR_E_NOTSUPPORTED
}

unsafe extern "C" fn get_ready_state(this: usize, out: *mut u32) -> u32 {
    put32(out, obj(this, 0).st().ready as u32);
    S_OK
}

com_thunks! {
    __wb_qi => wb_qi, 12;
    __wb_ar => wb_ar, 4;
    __wb_rel => wb_rel, 4;
    __wb_tic => type_info_count, 8;
    __wb_ti => notimpl, 16;
    __wb_ids => ids_of_names, 24;
    __wb_inv => invoke, 36;
    __wb_back => go_back, 4;
    __wb_fwd => go_forward, 4;
    __wb_home => go_home, 4;
    __ok4 => ok, 4;
    __ok8 => ok, 8;
    __ok12 => ok, 12;
    __ok16 => ok, 16;
    __ok20 => ok, 20;
    __ni4 => notimpl, 4;
    __ni8 => notimpl, 8;
    __ni12 => notimpl, 12;
    __ni16 => notimpl, 16;
    __ni20 => notimpl, 20;
    __ni24 => notimpl, 24;
    __sf4 => sfalse, 4;
    __sf8 => sfalse, 8;
    __wb_nav => wb_navigate, 24;
    __wb_refresh => refresh, 4;
    __wb_refresh2 => refresh2, 8;
    __wb_stop => stop, 4;
    __wb_self => get_self, 8;
    __wb_null => get_null, 8;
    __wb_doc => get_document, 8;
    __wb_true => get_true, 8;
    __wb_type => get_type, 8;
    __wb_gl => get_left, 8;
    __wb_pl => put_left, 8;
    __wb_gt => get_top, 8;
    __wb_pt => put_top, 8;
    __wb_gw => get_width, 8;
    __wb_pw => put_width, 8;
    __wb_gh => get_height, 8;
    __wb_ph => put_height, 8;
    __wb_lname => get_location_name, 8;
    __wb_lurl => get_location_url, 8;
    __wb_busy => get_busy, 8;
    __wb_c2w => client_to_window, 12;
    __wb_putp => put_property, 24;
    __wb_getp => get_property, 12;
    __wb_name => get_name, 8;
    __wb_hwnd => get_hwnd, 8;
    __wb_full => get_full_name, 8;
    __wb_path => get_path, 8;
    __wb_gvis => get_visible, 8;
    __wb_pvis => put_visible, 8;
    __wb_gsb => get_status_bar, 8;
    __wb_psb => put_status_bar, 8;
    __wb_gst => get_status_text, 8;
    __wb_pst => put_status_text, 8;
    __wb_gtb => get_tool_bar, 8;
    __wb_ptb => put_tool_bar, 8;
    __wb_gmb => get_menu_bar, 8;
    __wb_pmb => put_menu_bar, 8;
    __wb_gfs => get_full_screen, 8;
    __wb_pfs => put_full_screen, 8;
    __wb_nav2 => wb_navigate2, 24;
    __wb_qs => query_status_wb, 12;
    __wb_exec => exec_wb, 20;
    __wb_rs => get_ready_state, 8;
    __wb_goff => get_offline, 8;
    __wb_poff => put_offline, 8;
    __wb_gsil => get_silent, 8;
    __wb_psil => put_silent, 8;
    __wb_grab => get_reg_browser, 8;
    __wb_prab => put_reg_browser, 8;
    __wb_grdt => get_reg_drop, 8;
    __wb_prdt => put_reg_drop, 8;
    __wb_gth => get_theater, 8;
    __wb_pth => put_theater, 8;
    __wb_gab => get_address_bar, 8;
    __wb_pab => put_address_bar, 8;
    __wb_gres => get_resizable, 8;
    __wb_pres => put_resizable, 8;
}

static WB_VTBL: Vtbl<71> = Vtbl([
    __wb_qi, __wb_ar, __wb_rel,
    // IDispatch
    __wb_tic, __wb_ti, __wb_ids, __wb_inv,
    // IWebBrowser
    __wb_back, __wb_fwd, __wb_home, __ok4, __wb_nav, __wb_refresh, __wb_refresh2, __wb_stop,
    __wb_self, __wb_self, __wb_null, __wb_doc, __wb_true, __wb_type,
    __wb_gl, __wb_pl, __wb_gt, __wb_pt, __wb_gw, __wb_pw, __wb_gh, __wb_ph,
    __wb_lname, __wb_lurl, __wb_busy,
    // IWebBrowserApp
    __ok4, __wb_c2w, __wb_putp, __wb_getp, __wb_name, __wb_hwnd, __wb_full, __wb_path,
    __wb_gvis, __wb_pvis, __wb_gsb, __wb_psb, __wb_gst, __wb_pst, __wb_gtb, __wb_ptb,
    __wb_gmb, __wb_pmb, __wb_gfs, __wb_pfs,
    // IWebBrowser2
    __wb_nav2, __wb_qs, __wb_exec, __ni16, __wb_rs,
    __wb_goff, __wb_poff, __wb_gsil, __wb_psil, __wb_grab, __wb_prab, __wb_grdt, __wb_prdt,
    __wb_gth, __wb_pth, __wb_gab, __wb_pab, __wb_gres, __wb_pres,
]);

// ---- IOleObject ----

unsafe extern "C" fn set_client_site(this: usize, site: usize) -> u32 {
    let b = obj(this, OFF_OLE);
    log!("SetClientSite {site:#x}");
    let st = b.st();
    st.site = Ref::of(site);
    st.ipsite = None;
    S_OK
}

unsafe extern "C" fn get_client_site(this: usize, out: *mut usize) -> u32 {
    let b = obj(this, OFF_OLE);
    let s = b.st().site.as_ref().map_or(0, |s| s.get());
    add_ref(s);
    put(out, s);
    S_OK
}

unsafe extern "C" fn close(this: usize, _save: u32) -> u32 {
    let b = obj(this, OFF_OLE);
    log!("Close");
    view::deactivate(b);
    S_OK
}

const OLEIVERB_HIDE: i32 = -3;
const OLEIVERB_INPLACEACTIVATE: i32 = -5;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

unsafe extern "C" fn do_verb(this: usize, verb: i32, _msg: usize, site: usize, _lindex: i32, parent: u32, pos: *const Rect) -> u32 {
    let b = obj(this, OFF_OLE);
    log!("DoVerb {verb} parent {parent:#x}");
    if verb == OLEIVERB_HIDE {
        view::show(b, false);
        return S_OK;
    }
    if b.st().site.is_none() && site != 0 {
        b.st().site = Ref::of(site);
    }
    let pos = (!pos.is_null()).then(|| unsafe { pos.read_unaligned() });
    let r = view::activate(b, parent, pos);
    if failed(r) {
        return r;
    }
    if verb != OLEIVERB_INPLACEACTIVATE {
        view::ui_activate(b);
    }
    S_OK
}

unsafe extern "C" fn get_user_class_id(_this: usize, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write_unaligned(CLSID_WEBBROWSER) };
    S_OK
}

unsafe extern "C" fn get_user_type(_this: usize, _form: u32, out: *mut usize) -> u32 {
    put(out, 0);
    0x0004_0000 // OLE_S_USEREG
}

#[repr(C)]
struct SizeL {
    cx: i32,
    cy: i32,
}

unsafe extern "C" fn set_extent(this: usize, _aspect: u32, s: *const SizeL) -> u32 {
    if s.is_null() {
        return E_INVALIDARG;
    }
    let s = unsafe { s.read_unaligned() };
    obj(this, OFF_OLE).st().extent = (s.cx, s.cy);
    S_OK
}

unsafe extern "C" fn get_extent(this: usize, _aspect: u32, s: *mut SizeL) -> u32 {
    if s.is_null() {
        return E_POINTER;
    }
    let (cx, cy) = obj(this, OFF_OLE).st().extent;
    unsafe { s.write_unaligned(SizeL { cx, cy }) };
    S_OK
}

unsafe extern "C" fn ole_advise(_this: usize, _sink: usize, cookie: *mut u32) -> u32 {
    put32(cookie, 1);
    S_OK
}

/// OLEMISC_RECOMPOSEONRESIZE | CANTLINKINSIDE | INSIDEOUT |
/// ACTIVATEWHENVISIBLE | SETCLIENTSITEFIRST, as Internet Explorer's.
pub const MISC_STATUS: u32 = 0x0002_0191;

unsafe extern "C" fn get_misc_status(_this: usize, _aspect: u32, out: *mut u32) -> u32 {
    put32(out, MISC_STATUS);
    S_OK
}

com_thunks! {
    __ole_qi => ole_qi, 12;
    __ole_ar => ole_ar, 4;
    __ole_rel => ole_rel, 4;
    __ole_site => set_client_site, 8;
    __ole_gsite => get_client_site, 8;
    __ole_close => close, 8;
    __ole_verb => do_verb, 28;
    __ole_ucid => get_user_class_id, 8;
    __ole_utype => get_user_type, 12;
    __ole_sext => set_extent, 12;
    __ole_gext => get_extent, 12;
    __ole_adv => ole_advise, 12;
    __ole_misc => get_misc_status, 12;
}

static OLE_VTBL: Vtbl<24> = Vtbl([
    __ole_qi, __ole_ar, __ole_rel,
    __ole_site, __ole_gsite, __ok12, __ole_close, __ni12, __ni16, __ni16, __ni16,
    __ole_verb, __ni8, __ok4, __ok4, __ole_ucid, __ole_utype, __ole_sext, __ole_gext,
    __ole_adv, __ok8, __ni8, __ole_misc, __ni8,
]);

// ---- IOleInPlaceObject, IOleInPlaceActiveObject ----

unsafe extern "C" fn ipo_get_window(this: usize, out: *mut usize) -> u32 {
    let h = obj(this, OFF_IPO).st().view.hwnd;
    put(out, handle(h));
    if h == 0 { E_FAIL } else { S_OK }
}

unsafe extern "C" fn ipao_get_window(this: usize, out: *mut usize) -> u32 {
    unsafe { ipo_get_window(this - OFF_IPAO + OFF_IPO, out) }
}

unsafe extern "C" fn in_place_deactivate(this: usize) -> u32 {
    view::deactivate(obj(this, OFF_IPO));
    S_OK
}

unsafe extern "C" fn ui_deactivate(this: usize) -> u32 {
    view::ui_deactivate(obj(this, OFF_IPO));
    S_OK
}

unsafe extern "C" fn set_object_rects(this: usize, pos: *const Rect, _clip: *const Rect) -> u32 {
    if pos.is_null() {
        return E_INVALIDARG;
    }
    let p = unsafe { pos.read_unaligned() };
    view::place(obj(this, OFF_IPO), [p.l, p.t, p.r, p.b]);
    S_OK
}

com_thunks! {
    __ipo_qi => ipo_qi, 12;
    __ipo_ar => ipo_ar, 4;
    __ipo_rel => ipo_rel, 4;
    __ipo_win => ipo_get_window, 8;
    __ipo_deact => in_place_deactivate, 4;
    __ipo_uideact => ui_deactivate, 4;
    __ipo_rects => set_object_rects, 12;
    __ipao_qi => ipao_qi, 12;
    __ipao_ar => ipao_ar, 4;
    __ipao_rel => ipao_rel, 4;
    __ipao_win => ipao_get_window, 8;
}

static IPO_VTBL: Vtbl<9> = Vtbl([__ipo_qi, __ipo_ar, __ipo_rel, __ipo_win, __ni8, __ipo_deact, __ipo_uideact, __ipo_rects, __ni4]);

static IPAO_VTBL: Vtbl<10> = Vtbl([__ipao_qi, __ipao_ar, __ipao_rel, __ipao_win, __ni8, __sf8, __ok8, __ok8, __ok16, __ok8]);

// ---- IViewObject2 ----

unsafe extern "C" fn draw(_this: usize, _aspect: u32, _lindex: u32, _aspect_p: usize, _ptd: usize, _hdc_target: u32, hdc: u32, bounds: *const Rect, _wbounds: usize, _cont: usize, _cont_arg: usize) -> u32 {
    if hdc != 0 && !bounds.is_null() {
        view::fill_white(hdc, unsafe { bounds.read_unaligned() });
    }
    S_OK
}

unsafe extern "C" fn view_get_extent(this: usize, _aspect: u32, _lindex: u32, _ptd: usize, s: *mut SizeL) -> u32 {
    unsafe { get_extent(this - OFF_VIEW + OFF_OLE, 1, s) }
}

com_thunks! {
    __view_qi => view_qi, 12;
    __view_ar => view_ar, 4;
    __view_rel => view_rel, 4;
    __view_draw => draw, 44;
    __view_ext => view_get_extent, 20;
}

static VIEW_VTBL: Vtbl<10> = Vtbl([__view_qi, __view_ar, __view_rel, __view_draw, __ni24, __ni20, __ni8, __ok16, __ni16, __view_ext]);

// ---- IPersistStreamInit, IPersistPropertyBag ----

unsafe extern "C" fn get_class_id(_this: usize, out: *mut Guid) -> u32 {
    unsafe { get_user_class_id(0, out) }
}

/// What Internet Explorer's control keeps in a stream (Delphi's forms have
/// it as ControlData): a size, then the extent; the rest is read and kept
/// as it is.
unsafe extern "C" fn psi_load(this: usize, stm: usize) -> u32 {
    let b = obj(this, OFF_PSI);
    let mut n = [0u8; 4];
    let mut got = 0u32;
    if stm == 0 || failed(call(stm, 3, &[n.as_mut_ptr() as usize, 4, &mut got as *mut u32 as usize])) || got != 4 {
        return S_OK;
    }
    let size = u32::from_le_bytes(n) as usize;
    if !(12..=4096).contains(&size) {
        return S_OK;
    }
    let mut rest = alloc::vec![0u8; size - 4];
    call(stm, 3, &[rest.as_mut_ptr() as usize, rest.len(), &mut got as *mut u32 as usize]);
    let cx = i32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
    let cy = i32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]);
    if cx > 0 && cy > 0 {
        b.st().extent = (cx, cy);
    }
    S_OK
}

const STREAM_SIZE: usize = 0x4C;

unsafe extern "C" fn psi_save(this: usize, stm: usize, _clear: u32) -> u32 {
    let (cx, cy) = obj(this, OFF_PSI).st().extent;
    let mut d = alloc::vec![0u8; STREAM_SIZE];
    d[0..4].copy_from_slice(&(STREAM_SIZE as u32).to_le_bytes());
    d[4..8].copy_from_slice(&cx.to_le_bytes());
    d[8..12].copy_from_slice(&cy.to_le_bytes());
    let mut n = 0u32;
    call(stm, 4, &[d.as_ptr() as usize, d.len(), &mut n as *mut u32 as usize])
}

unsafe extern "C" fn psi_size_max(_this: usize, out: *mut [u32; 2]) -> u32 {
    if !out.is_null() {
        unsafe { out.write_unaligned([STREAM_SIZE as u32, 0]) };
    }
    S_OK
}

com_thunks! {
    __psi_qi => psi_qi, 12;
    __psi_ar => psi_ar, 4;
    __psi_rel => psi_rel, 4;
    __psi_cid => get_class_id, 8;
    __psi_load => psi_load, 8;
    __psi_save => psi_save, 12;
    __psi_max => psi_size_max, 8;
    __pbag_qi => pbag_qi, 12;
    __pbag_ar => pbag_ar, 4;
    __pbag_rel => pbag_rel, 4;
    __pstg_qi => pstg_qi, 12;
    __pstg_ar => pstg_ar, 4;
    __pstg_rel => pstg_rel, 4;
}

static PSI_VTBL: Vtbl<9> = Vtbl([__psi_qi, __psi_ar, __psi_rel, __psi_cid, __sf4, __psi_load, __psi_save, __psi_max, __ok4]);

static PBAG_VTBL: Vtbl<7> = Vtbl([__pbag_qi, __pbag_ar, __pbag_rel, __psi_cid, __ok4, __ok12, __ok16]);

/// IPersistStorage, which OleCreate asks for (FrontPage's Preview tab):
/// the control keeps nothing in the storage, as Internet Explorer's
/// keeps nothing there that a page needs.
static PSTG_VTBL: Vtbl<10> = Vtbl([__pstg_qi, __pstg_ar, __pstg_rel, __psi_cid, __sf4, __ok8, __ok8, __ok12, __ok8, __ok4]);

// ---- IOleControl ----

/// CONTROLINFO.
#[repr(C)]
struct ControlInfo {
    cb: u32,
    accel: usize,
    n_accel: u16,
    flags: u32,
}

unsafe extern "C" fn get_control_info(_this: usize, ci: *mut ControlInfo) -> u32 {
    if ci.is_null() {
        return E_POINTER;
    }
    unsafe { ci.write_unaligned(ControlInfo { cb: size_of::<ControlInfo>() as u32, accel: 0, n_accel: 0, flags: 0 }) };
    S_OK
}

com_thunks! {
    __ctl_qi => ctl_qi, 12;
    __ctl_ar => ctl_ar, 4;
    __ctl_rel => ctl_rel, 4;
    __ctl_info => get_control_info, 8;
}

static CTL_VTBL: Vtbl<7> = Vtbl([__ctl_qi, __ctl_ar, __ctl_rel, __ctl_info, __ni8, __ok8, __ok8]);

// ---- Connection points ----

const CONNECT_E_NOCONNECTION: u32 = 0x8004_0200;
const CONNECT_E_CANNOTCONNECT: u32 = 0x8004_0202;

unsafe extern "C" fn find_connection_point(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let b = obj(this, OFF_CPC);
    let g = guid_at(iid);
    let off = if g == DIID_DWEBBROWSEREVENTS2 {
        OFF_CP2
    } else if g == DIID_DWEBBROWSEREVENTS {
        OFF_CP1
    } else {
        log!("FindConnectionPoint {}: no", crate::guid_str(&g));
        put(out, 0);
        return CONNECT_E_NOCONNECTION;
    };
    add(b);
    put(out, b.unk() + off);
    S_OK
}

/// A connection point: `this` at OFF_CP2 (DWebBrowserEvents2's) or OFF_CP1.
fn cp(this: usize) -> (&'static Browser, bool) {
    let two = unsafe { *(this as *const *const Fp) } == CP2_VTBL.0.as_ptr();
    (obj(this, if two { OFF_CP2 } else { OFF_CP1 }), two)
}

unsafe extern "C" fn cp_qi(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let g = guid_at(iid);
    if g == IID_IUNKNOWN || g == IID_ICONNECTIONPOINT {
        add(cp(this).0);
        put(out, this);
        return S_OK;
    }
    put(out, 0);
    E_NOINTERFACE
}

unsafe extern "C" fn cp_ar(this: usize) -> u32 {
    add(cp(this).0)
}

unsafe extern "C" fn cp_rel(this: usize) -> u32 {
    rel(cp(this).0)
}

unsafe extern "C" fn cp_interface(this: usize, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let iid = if cp(this).1 { DIID_DWEBBROWSEREVENTS2 } else { DIID_DWEBBROWSEREVENTS };
    unsafe { out.write_unaligned(iid) };
    S_OK
}

unsafe extern "C" fn cp_container(this: usize, out: *mut usize) -> u32 {
    let b = cp(this).0;
    add(b);
    put(out, b.unk() + OFF_CPC);
    S_OK
}

unsafe extern "C" fn cp_advise(this: usize, sink: usize, cookie: *mut u32) -> u32 {
    let (b, two) = cp(this);
    let iid = if two { DIID_DWEBBROWSEREVENTS2 } else { DIID_DWEBBROWSEREVENTS };
    let Some(s) = query(sink, &iid).or_else(|| query(sink, &IID_IDISPATCH)) else {
        put32(cookie, 0);
        return CONNECT_E_CANNOTCONNECT;
    };
    let st = b.st();
    let c = st.next_cookie;
    st.next_cookie += 1;
    st.sinks.push((c, s, two));
    log!("Advise {} -> {c}", if two { "DWebBrowserEvents2" } else { "DWebBrowserEvents" });
    put32(cookie, c);
    S_OK
}

unsafe extern "C" fn cp_unadvise(this: usize, cookie: u32) -> u32 {
    let b = cp(this).0;
    let st = b.st();
    match st.sinks.iter().position(|s| s.0 == cookie) {
        Some(i) => {
            let s = st.sinks.remove(i);
            drop(s);
            S_OK
        }
        None => CONNECT_E_NOCONNECTION,
    }
}

com_thunks! {
    __cpc_qi => cpc_qi, 12;
    __cpc_ar => cpc_ar, 4;
    __cpc_rel => cpc_rel, 4;
    __cpc_find => find_connection_point, 12;
    __cp_qi => cp_qi, 12;
    __cp_ar => cp_ar, 4;
    __cp_rel => cp_rel, 4;
    __cp_iid => cp_interface, 8;
    __cp_cpc => cp_container, 8;
    __cp_adv => cp_advise, 12;
    __cp_unadv => cp_unadvise, 8;
}

static CPC_VTBL: Vtbl<5> = Vtbl([__cpc_qi, __cpc_ar, __cpc_rel, __ni8, __cpc_find]);

static CP2_VTBL: Vtbl<8> = Vtbl([__cp_qi, __cp_ar, __cp_rel, __cp_iid, __cp_cpc, __cp_adv, __cp_unadv, __ni8]);
static CP1_VTBL: Vtbl<8> = Vtbl([__cp_qi, __cp_ar, __cp_rel, __cp_iid, __cp_cpc, __cp_adv, __cp_unadv, __ni8]);

// ---- IProvideClassInfo2 ----

unsafe extern "C" fn get_guid(_this: usize, kind: u32, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    if kind != 1 {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(DIID_DWEBBROWSEREVENTS2) };
    S_OK
}

com_thunks! {
    __pci_qi => pci_qi, 12;
    __pci_ar => pci_ar, 4;
    __pci_rel => pci_rel, 4;
    __pci_guid => get_guid, 12;
}

static PCI_VTBL: Vtbl<5> = Vtbl([__pci_qi, __pci_ar, __pci_rel, __ni8, __pci_guid]);
