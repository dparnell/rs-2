//! The page's DOM for programs, as MSHTML gives it: the Document's members
//! beyond what document.rs does itself, its elements, collections, styles
//! and window, by IDispatch and by MSHTML's typed interfaces (dom_gen.rs,
//! made from MinGW-w64's mshtml.h by tools/scripts/gen_w32ie_dom.py).
//!
//! Every such object here stands for an object of the page's scripts in
//! WebRS2, by number (0 the document, 1 the window, the others numbered as
//! the page hands them out). A member's call, read or write is a `d` line
//! to WebRS2 (embed.rs lists them), which the page's script thread answers
//! (webjs's prelude, `__ie_invoke`, maps MSHTML's names to the DOM's); the
//! caller's thread waits for the answer, handling WebRS2's other lines
//! meanwhile, so the page may call back into the program (an alert, a
//! method of window.external, an event handler of the program's).
//!
//! The program's own IDispatch objects given to the page (event handlers
//! as `element.onclick = obj`, attachEvent, arguments) are "host objects":
//! numbered here, and the page calls them through `ext` questions.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::browser::{Browser, DispParams};
use crate::com::*;
use crate::dom_gen as g;
use crate::{log, PTR};

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetMessageW"]
    fn GetMessageW(msg: *mut [usize; 8], h: u32, lo: u32, hi: u32) -> i32;
    #[link_name = "W32USER.DispatchMessageW"]
    fn DispatchMessageW(msg: *const [usize; 8]) -> usize;
    #[link_name = "W32USER.GetWindowThreadProcessId"]
    fn GetWindowThreadProcessId(h: u32, pid: usize) -> u32;
    #[link_name = "W32KERN.GetCurrentThreadId"]
    fn GetCurrentThreadId() -> u32;
}

const DISP_E_EXCEPTION: u32 = 0x8002_0009;
const VT_UNKNOWN: u16 = 13;
const VT_ERROR: u16 = 10;
/// The first DISPID of names learned from GetIDsOfNames.
const NAME_BASE: i32 = 0x0001_0000;

/// A method of a typed interface: its DOM name, how it is used (0 call, 1
/// read, 2 write) and its parameters (upper case in, lower case out: S
/// BSTR, V VARIANT, B VARIANT_BOOL, L a whole number, F float, D double, A
/// SAFEARRAY, O an interface; s v b l h f d o the same as out pointers);
/// out_iid is the interface of an object put out (255: IDispatch).
pub struct Slot {
    pub name: &'static str,
    pub kind: u8,
    pub params: &'static [u8],
    pub out_iid: u8,
}

/// A browser's page objects and the program's objects the page holds.
#[derive(Default)]
pub struct DomState {
    /// The page's number: objects of an older page are gone.
    pub page: u32,
    /// The objects here: (page, number, Obj).
    objs: Vec<(u32, u32, usize)>,
    /// The program's objects (by number - 1; window.external is 0).
    hosts: Vec<Ref>,
    /// Answers come: (request, ok, value or message).
    answers: Vec<(u32, bool, String)>,
    next: u32,
}

/// One of the page's objects.
#[repr(C)]
pub struct Obj {
    vtbls: [*const Fp; g::COUNT],
    refs: AtomicU32,
    /// The browser (AddRef'd).
    browser: usize,
    handle: u32,
    /// The page it is of (u32::MAX: the document and the window, which
    /// are the page's whichever page it is).
    page: u32,
    kind: String,
}

impl Obj {
    fn browser(&self) -> &Browser {
        unsafe { &*(self.browser as *const Browser) }
    }
}

// ---- Names ----

struct Names {
    busy: AtomicBool,
    list: core::cell::UnsafeCell<Vec<String>>,
}
unsafe impl Sync for Names {}

static NAMES: Names = Names { busy: AtomicBool::new(false), list: core::cell::UnsafeCell::new(Vec::new()) };

fn names<R>(f: impl FnOnce(&mut Vec<String>) -> R) -> R {
    while NAMES.busy.swap(true, Ordering::Acquire) {
        core::hint::spin_loop();
    }
    let r = f(unsafe { &mut *NAMES.list.get() });
    NAMES.busy.store(false, Ordering::Release);
    r
}

/// The DISPID of a member's name (any name: the page says whether there is
/// such a member when it is used).
pub fn dispid(name: &str) -> i32 {
    names(|l| {
        let i = match l.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                l.push(String::from(name));
                l.len() - 1
            }
        };
        NAME_BASE + i as i32
    })
}

fn name_of(id: i32) -> Option<String> {
    if id == 0 {
        return Some(String::new());
    }
    names(|l| l.get((id - NAME_BASE) as usize).cloned())
}

// ---- Objects ----

/// The browser goes to another page: its objects are of the old one.
pub fn new_page(b: &Browser) {
    let d = &mut b.st().dom;
    d.page = d.page.wrapping_add(1);
    // Released after the borrow: a host object's Release may call back.
    let hosts = core::mem::take(&mut d.hosts);
    drop(hosts);
}

/// An interface `iface` of the page's object `handle` (AddRef'd).
pub fn object(b: &Browser, handle: u32, kind: &str, iface: usize) -> usize {
    if handle == 0 && (iface == g::I_IDISPATCH || iface == g::I_IHTMLDOCUMENT2) {
        // The document is the Document object.
        return crate::document::get(b);
    }
    let st = b.st();
    let page = if handle < 2 { u32::MAX } else { st.dom.page };
    if let Some(&(_, _, p)) = st.dom.objs.iter().find(|o| o.0 == page && o.1 == handle) {
        let o = unsafe { &*(p as *const Obj) };
        o.refs.fetch_add(1, Ordering::SeqCst);
        return p + PTR * iface;
    }
    add_ref(b.unk());
    let kind = match handle {
        0 => "document",
        1 => "window",
        _ => kind,
    };
    let o = Box::new(Obj { vtbls: g::vtbls(), refs: AtomicU32::new(1), browser: b.unk(), handle, page, kind: String::from(kind) });
    let p = Box::into_raw(o) as usize;
    st.dom.objs.push((page, handle, p));
    p + PTR * iface
}

fn release_obj(o: &Obj) -> u32 {
    let n = o.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        let p = o as *const Obj as usize;
        let browser = o.browser;
        o.browser().st().dom.objs.retain(|x| x.2 != p);
        drop(unsafe { Box::from_raw(p as *mut Obj) });
        release(browser);
    }
    n
}

/// The Obj of an interface pointer of ours, and which interface.
fn ours(p: usize) -> Option<(&'static Obj, usize)> {
    if p == 0 {
        return None;
    }
    let vt = unsafe { *(p as *const *const Fp) };
    let i = g::vtbls().iter().position(|&v| v == vt)?;
    Some((unsafe { &*((p - PTR * i) as *const Obj) }, i))
}

/// Whether an object of the page's kind has the interface.
fn has(kind: &str, i: usize) -> bool {
    use g::*;
    if i == I_IDISPATCH {
        return true;
    }
    match kind {
        "document" => i == I_IHTMLDOCUMENT2 || i == I_IHTMLDOCUMENT3 || i == I_IHTMLDOMNODE,
        "window" => i == I_IHTMLWINDOW2,
        "collection" => i == I_IHTMLELEMENTCOLLECTION,
        "style" => i == I_IHTMLSTYLE,
        "text" => i == I_IHTMLDOMNODE,
        "event" => i == I_IHTMLEVENTOBJ,
        "location" => i == I_IHTMLLOCATION,
        _ => match kind.strip_prefix("element:") {
            Some(tag) => {
                i == I_IHTMLELEMENT
                    || i == I_IHTMLELEMENT2
                    || i == I_IHTMLDOMNODE
                    || i == match tag {
                        "INPUT" => I_IHTMLINPUTELEMENT,
                        "TEXTAREA" => I_IHTMLTEXTAREAELEMENT,
                        "SELECT" => I_IHTMLSELECTELEMENT,
                        "OPTION" => I_IHTMLOPTIONELEMENT,
                        "FORM" => I_IHTMLFORMELEMENT,
                        "A" => I_IHTMLANCHORELEMENT,
                        "IMG" => I_IHTMLIMGELEMENT,
                        "BODY" => I_IHTMLBODYELEMENT,
                        _ => usize::MAX,
                    }
            }
            None => false,
        },
    }
}

/// The interface an IID names, by number.
pub fn iface_of(iid: &Guid) -> Option<usize> {
    if *iid == IID_IUNKNOWN {
        return Some(g::I_IDISPATCH);
    }
    g::IIDS.iter().position(|i| i == iid).or_else(|| g::ALIASES.iter().find(|a| a.0 == *iid).map(|a| a.1))
}

fn qi(o: &Obj, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let gd = guid_at(iid);
    if o.handle == 0 && iface_of(&gd).is_none_or(|i| i != g::I_IHTMLDOCUMENT3 && i != g::I_IHTMLDOMNODE) {
        // The Document's own (IHTMLDocument2, IPersistStreamInit...).
        let d = crate::document::get(o.browser());
        let r = call(d, 0, &[iid as usize, out as usize]);
        release(d);
        return r;
    }
    match iface_of(&gd) {
        Some(i) if has(&o.kind, i) => {
            o.refs.fetch_add(1, Ordering::SeqCst);
            put(out, o as *const Obj as usize + PTR * i);
            S_OK
        }
        _ => {
            log!("{} QueryInterface {}: no", o.kind, crate::guid_str(&gd));
            put(out, 0);
            E_NOINTERFACE
        }
    }
}

// ---- Values ----
//
// Values cross the pipe as WebRS2's embed.rs writes them: u, n, b0/b1,
// d<number>, s<text>, o<n>:<kind> (a page object), h<n> (a host object).

/// A program's object for the page: one of the page's own, else a host
/// object.
fn object_token(b: &Browser, p: usize) -> String {
    if p == 0 {
        return "n".into();
    }
    if let Some((o, _)) = ours(p) {
        return alloc::format!("o{}", o.handle);
    }
    if crate::document::is_doc(p) {
        return "o0".into();
    }
    let Some(disp) = query(p, &IID_IDISPATCH) else { return "n".into() };
    let hosts = &mut b.st().dom.hosts;
    let id = match hosts.iter().position(|h| h.get() == disp.get()) {
        Some(i) => i + 1,
        None => {
            hosts.push(disp);
            hosts.len()
        }
    };
    alloc::format!("h{id}")
}

/// A VARIANT for the page.
pub fn token(b: &Browser, v: *const Variant) -> String {
    if v.is_null() {
        return "u".into();
    }
    let mut a = Variant::default();
    if failed(unsafe { VariantCopyInd(&mut a, v) }) {
        return "u".into();
    }
    let t = match a.vt {
        VT_EMPTY | VT_ERROR => "u".into(),
        1 => "n".into(),
        VT_BOOL => alloc::format!("b{}", (a.lo as u16 != 0) as u8),
        VT_BSTR => alloc::format!("s{}", show(&bstr_text(a.lo))),
        VT_DISPATCH | VT_UNKNOWN => object_token(b, a.lo),
        _ => match convert(&a, 5) {
            Some(d) => alloc::format!("d{}", d.as_f64()),
            None => match var_text(&a) {
                Some(t) => alloc::format!("s{}", show(&t)),
                None => "u".into(),
            },
        },
    };
    unsafe { VariantClear(&mut a) };
    t
}

fn number(t: &str) -> Option<f64> {
    match t.split_at(t.len().min(1)) {
        ("d", n) => n.parse().ok(),
        ("b", n) => Some((n == "1") as u32 as f64),
        ("s", n) => n.trim().parse().ok(),
        _ => None,
    }
}

/// A value's text, as JScript's String() makes it (None: null or
/// undefined, an empty BSTR to programs).
fn text(t: &str) -> Option<String> {
    let (k, rest) = t.split_at(t.len().min(1));
    match k {
        "s" => Some(rest.into()),
        "d" => Some(rest.into()),
        "b" => Some(if rest == "1" { "true" } else { "false" }.into()),
        "o" => Some("[object]".into()),
        "h" => Some("[object]".into()),
        _ => None,
    }
}

fn truth(t: &str) -> bool {
    match t.split_at(t.len().min(1)) {
        ("b", n) => n == "1",
        ("d", n) => n.parse::<f64>().is_ok_and(|x| x != 0.0 && !x.is_nan()),
        ("s", s) => !s.is_empty(),
        ("o", _) | ("h", _) => true,
        _ => false,
    }
}

/// An object value for the program as interface `iface` (0 if it is
/// not one).
fn object_out(b: &Browser, t: &str, iface: usize) -> usize {
    let (k, rest) = t.split_at(t.len().min(1));
    match k {
        "o" => {
            let (n, kind) = rest.split_once(':').unwrap_or((rest, ""));
            match n.parse() {
                Ok(n) => object(b, n, kind, iface),
                Err(_) => 0,
            }
        }
        "h" => match rest.parse::<usize>().ok().and_then(|i| b.st().dom.hosts.get(i.wrapping_sub(1))) {
            Some(h) => {
                add_ref(h.get());
                h.get()
            }
            None => 0,
        },
        _ => 0,
    }
}

/// A value from the page as a VARIANT.
pub fn variant(b: &Browser, t: &str) -> Variant {
    let (k, rest) = t.split_at(t.len().min(1));
    match k {
        "n" => Variant::of(1, 0),
        "b" => Variant::bool(rest == "1"),
        "d" => match rest.parse::<f64>() {
            // Whole numbers as VT_I4, as JScript gives them.
            Ok(n) if n >= i32::MIN as f64 && n <= i32::MAX as f64 && (n as i32) as f64 == n => Variant::i4(n as i32),
            Ok(n) => Variant::r8(n),
            Err(_) => Variant::default(),
        },
        "s" => Variant::str(&w(rest)),
        "o" | "h" => match object_out(b, t, g::I_IDISPATCH) {
            0 => Variant::of(1, 0),
            p => Variant::of(VT_DISPATCH, p),
        },
        _ => Variant::default(),
    }
}

/// A program's host object by number (0: none).
pub fn host(b: &Browser, id: usize) -> Option<Ref> {
    b.st().dom.hosts.get(id.wrapping_sub(1)).cloned()
}

// ---- Asking the page ----

/// A `d` request: ask the page's object `handle` and wait for the answer
/// (a value), handling WebRS2's other lines meanwhile.
pub fn request(b: &Browser, page: u32, kind: u8, handle: u32, name: &str, args: &[String]) -> Result<String, String> {
    let st = b.st();
    if page != u32::MAX && page != st.dom.page {
        return Err("The page this object was of has gone".into());
    }
    let hwnd = st.view.hwnd;
    if hwnd == 0 || !crate::view::connected(b) {
        return Err("There is no page".into());
    }
    if unsafe { GetWindowThreadProcessId(hwnd, 0) != GetCurrentThreadId() } {
        return Err("The page is the control's thread's".into());
    }
    st.dom.next = st.dom.next.wrapping_add(1);
    let id = st.dom.next;
    let ids = alloc::format!("{id}");
    let ks = alloc::format!("{kind}");
    let hs = alloc::format!("{handle}");
    let mut f: Vec<&str> = alloc::vec!["d", &ids, &ks, &hs, name];
    f.extend(args.iter().map(String::as_str));
    log!("dom {kind} {handle}.{name} {:?}", args);
    crate::view::send(b, &f);
    loop {
        let st = b.st();
        if let Some(i) = st.dom.answers.iter().position(|a| a.0 == id) {
            let (_, ok, v) = st.dom.answers.remove(i);
            log!("dom {handle}.{name}: {} {}", if ok { "ok" } else { "err" }, v.chars().take(80).collect::<String>());
            return if ok { Ok(v) } else { Err(v) };
        }
        if !crate::view::connected(b) {
            return Err("WebRS2 has ended".into());
        }
        // (MSG is 28 bytes, 48 in Win64.)
        let mut msg = [0usize; 8];
        if unsafe { GetMessageW(&mut msg, hwnd, crate::view::WM_LINE, crate::view::WM_LINE) } <= 0 {
            return Err("The page's window has gone".into());
        }
        unsafe { DispatchMessageW(&msg) };
    }
}

/// WebRS2's answer to a request (`r ID ok VALUE` or `r ID err MESSAGE`).
pub fn answered(b: &Browser, f: &[String]) {
    let id = f.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let ok = f.get(2).is_some_and(|s| s == "ok");
    b.st().dom.answers.push((id, ok, f.get(3).cloned().unwrap_or_default()));
}

// ---- IDispatch ----

/// GetIDsOfNames: every name has a DISPID.
fn ids(names: *const usize, n: u32, out: *mut i32) -> u32 {
    for i in 0..n as usize {
        let name = show(&wide(unsafe { *names.add(i) }));
        unsafe { out.add(i).write(dispid(&name)) };
    }
    S_OK
}

/// Invoke on the page's object `handle`.
#[allow(clippy::too_many_arguments)]
pub fn invoke(b: &Browser, page: u32, handle: u32, id: i32, flags: u32, params: *const DispParams, result: *mut Variant, exc: *mut ExcepInfo) -> u32 {
    let Some(name) = name_of(id) else { return DISP_E_MEMBERNOTFOUND };
    let (vars, count) = if params.is_null() { (core::ptr::null(), 0) } else { unsafe { ((*params).args as *const Variant, (*params).n as usize) } };
    // DISPPARAMS has the arguments last first.
    let args: Vec<String> = (0..count).map(|i| token(b, vars.wrapping_add(count - 1 - i))).collect();
    let kind = if flags & 0xC != 0 {
        2
    } else if flags & 3 == 3 {
        3
    } else if flags & 2 != 0 {
        1
    } else {
        0
    };
    match request(b, page, kind, handle, &name, &args) {
        Ok(v) => {
            put_var(result, variant(b, &v));
            S_OK
        }
        Err(e) => {
            if !exc.is_null() {
                unsafe { exc.write_unaligned(ExcepInfo { source: bstr(&w("htmlfile")), desc: bstr(&w(&e)), scode: E_FAIL, ..Default::default() }) };
            }
            DISP_E_EXCEPTION
        }
    }
}

// ---- The interfaces' methods ----

/// Every method of every interface (dom_gen.rs's thunks): `args` is the
/// stack (this first), `code` the interface's number << 16 | the slot.
#[cfg(target_arch = "x86")]
pub(crate) extern "C" fn typed_call(args: *const usize, code: u32) -> u32 {
    typed(args, code, core::ptr::null())
}

/// In x64 the first four arguments are in the stack's places for them, and
/// `xmm` has the registers XMM1 to XMM3 (a float or double among the four
/// is there).
#[cfg(target_arch = "x86_64")]
pub(crate) extern "C" fn typed_call(args: *const usize, code: u32, xmm: *const usize) -> u32 {
    typed(args, code, xmm)
}

fn typed(args: *const usize, code: u32, xmm: *const usize) -> u32 {
    const X64: bool = cfg!(target_arch = "x86_64");
    let iface = (code >> 16) as usize;
    let slot = (code & 0xFFFF) as usize;
    let a = |i: usize| unsafe { args.add(i).read_unaligned() };
    // A float's or double's place.
    let real = |i: usize| if X64 && i <= 3 { unsafe { xmm.add(i - 1).read() } } else { a(i) };
    let this = a(0);
    let (b, page, handle, o) = match ours(this) {
        Some((o, _)) => (o.browser(), o.page, o.handle, Some(o)),
        None => match crate::document::browser_of(this) {
            Some(b) => (b, u32::MAX, 0, None),
            None => return E_FAIL,
        },
    };
    if let Some(o) = o {
        match slot {
            0 => return qi(o, a(1) as *const Guid, a(2) as *mut usize),
            1 => return o.refs.fetch_add(1, Ordering::SeqCst) + 1,
            2 => return release_obj(o),
            3 => {
                put32(a(1) as *mut u32, 0);
                return S_OK;
            }
            4 => return E_NOTIMPL,
            5 => return ids(a(2) as *const usize, a(3) as u32, a(5) as *mut i32),
            6 => return invoke(b, page, handle, a(1) as i32, a(4) as u32, a(5) as *const DispParams, a(6) as *mut Variant, a(7) as *mut ExcepInfo),
            _ => {}
        }
    }
    let Some(s) = slot.checked_sub(7).and_then(|i| g::SLOTS[iface].get(i)) else { return E_NOTIMPL };
    if s.out_iid == 255 && s.params.contains(&b'o') {
        // An object of an interface not here.
        log!("{}: an interface not here", s.name);
        return E_NOTIMPL;
    }
    let mut p = 1usize;
    let mut ins: Vec<String> = Vec::new();
    let mut out: Option<(u8, usize)> = None;
    for &k in s.params {
        match k {
            b'S' => ins.push(alloc::format!("s{}", show(&bstr_text(a(p))))),
            // (x64 has a VARIANT by value as a pointer to a copy.)
            b'V' => ins.push(token(b, if X64 { a(p) } else { args.wrapping_add(p) as usize } as *const Variant)),
            b'B' => ins.push(alloc::format!("b{}", (a(p) as u16 != 0) as u8)),
            b'L' => ins.push(alloc::format!("d{}", a(p) as i32)),
            b'F' => ins.push(alloc::format!("d{}", f32::from_bits(real(p) as u32))),
            b'D' => ins.push(alloc::format!("d{}", f64::from_bits(if X64 { real(p) as u64 } else { a(p) as u64 | (a(p + 1) as u64) << 32 }))),
            b'A' => ins.push(alloc::format!("s{}", show(&crate::document::array_text(a(p))))),
            b'O' => ins.push(object_token(b, a(p))),
            b'X' => ins.push("u".into()),
            k => {
                out = Some((k, a(p)));
                // Cleared at its own size (a VARIANT_BOOL is 2 bytes, a
                // BSTR or an object a pointer).
                match k {
                    b'b' | b'h' => put16(a(p) as *mut u16, 0),
                    b's' | b'o' => put(a(p) as *mut usize, 0),
                    _ => put32(a(p) as *mut u32, 0),
                }
            }
        }
        p += match k {
            b'V' if !X64 => 4,
            b'D' if !X64 => 2,
            _ => 1,
        };
    }
    if s.kind == 0 {
        // Optional VARIANTs left out.
        while ins.last().is_some_and(|t| t == "u") {
            ins.pop();
        }
    }
    let r = match request(b, page, s.kind, handle, s.name, &ins) {
        Ok(v) => v,
        Err(e) => {
            log!("{}: {e}", s.name);
            return E_FAIL;
        }
    };
    let Some((k, ptr)) = out else { return S_OK };
    if ptr == 0 {
        return S_OK;
    }
    unsafe {
        match k {
            b's' => *(ptr as *mut usize) = text(&r).map_or(0, |t| bstr(&w(&t))),
            b'v' => (ptr as *mut Variant).write_unaligned(variant(b, &r)),
            b'b' => *(ptr as *mut u16) = if truth(&r) { 0xFFFF } else { 0 },
            b'l' => *(ptr as *mut i32) = number(&r).unwrap_or(0.0) as i32,
            b'h' => *(ptr as *mut i16) = number(&r).unwrap_or(0.0) as i16,
            b'f' => *(ptr as *mut f32) = number(&r).unwrap_or(0.0) as f32,
            b'd' => (ptr as *mut f64).write_unaligned(number(&r).unwrap_or(0.0)),
            b'o' => *(ptr as *mut usize) = object_out(b, &r, s.out_iid as usize),
            _ => {}
        }
    }
    S_OK
}
