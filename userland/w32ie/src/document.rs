//! The document of the WebBrowser control's page (its Document property):
//! for now what programs use to give it HTML of their own:
//! IHTMLDocument2's write, writeln, open and close (and by IDispatch),
//! IPersistStreamInit::Load, and ICustomDoc::SetUIHandler. The page's DOM
//! is not here: the members that would need it say E_NOTIMPL.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::browser::{self, Browser};
use crate::com::*;
use crate::com_thunks;
use crate::log;

const OFF_PSI: u32 = 4;
const OFF_CUSTOM: u32 = 8;

const IID_IHTMLDOCUMENT: Guid = guid(0x626F_C520, 0xA41E, 0x11CF, [0xA7, 0x31, 0x00, 0xA0, 0xC9, 0x08, 0x26, 0x37]);
const IID_IHTMLDOCUMENT2: Guid = guid(0x332C_4425, 0x26CB, 0x11D0, [0xB4, 0x83, 0x00, 0xC0, 0x4F, 0xD9, 0x01, 0x19]);
const IID_ICUSTOMDOC: Guid = guid(0x3050_F3F0, 0x98B5, 0x11CF, [0xBB, 0x82, 0x00, 0xAA, 0x00, 0xBD, 0xCE, 0x0B]);
const CLSID_HTMLDOCUMENT: Guid = guid(0x2533_6920, 0x03F9, 0x11CF, [0x8F, 0xD0, 0x00, 0xAA, 0x00, 0x68, 0x6F, 0x13]);

#[repr(C)]
pub struct Doc {
    vtbls: [*const Fp; 3],
    refs: AtomicU32,
    /// The browser (no reference: it holds ours), 0 once it has gone.
    browser: AtomicU32,
    st: UnsafeCell<DocState>,
}

#[derive(Default)]
struct DocState {
    /// What write() has given since the document was opened.
    text: Wide,
    open: bool,
    /// Written, not yet sent to the page.
    pending: bool,
    /// The bytes last given (IPersistStreamInit::Save writes them).
    last: Vec<u8>,
}

impl Doc {
    fn st(&self) -> &mut DocState {
        unsafe { &mut *self.st.get() }
    }
    fn browser(&self) -> Option<&Browser> {
        match self.browser.load(Ordering::SeqCst) {
            0 => None,
            p => Some(unsafe { &*(p as *const Browser) }),
        }
    }
}

fn obj<'a>(this: u32, off: u32) -> &'a Doc {
    unsafe { &*((this - off) as *const Doc) }
}

/// The browser's document, made on first use (a reference for the caller).
pub fn get(b: &Browser) -> u32 {
    let st = b.st();
    if st.doc == 0 {
        let d = Box::new(Doc {
            vtbls: [DOC_VTBL.0.as_ptr(), PSI_VTBL.0.as_ptr(), CUSTOM_VTBL.0.as_ptr()],
            refs: AtomicU32::new(1),
            browser: AtomicU32::new(b.unk()),
            st: UnsafeCell::new(DocState::default()),
        });
        st.doc = Box::into_raw(d) as u32;
    }
    add_ref(st.doc);
    st.doc
}

/// The browser goes.
pub fn detach(b: &Browser) {
    let d = core::mem::take(&mut b.st().doc);
    if d != 0 {
        obj(d, 0).browser.store(0, Ordering::SeqCst);
        release(d);
    }
}

/// A page from elsewhere: what was written is forgotten.
pub fn reset(b: &Browser) {
    if b.st().doc != 0 {
        let s = obj(b.st().doc, 0).st();
        s.open = false;
        s.pending = false;
        s.text.clear();
    }
}

/// Send what was written to the page now.
pub fn flush(b: &Browser) {
    if b.st().doc == 0 {
        return;
    }
    let s = obj(b.st().doc, 0).st();
    if !s.pending {
        return;
    }
    s.pending = false;
    let bytes = show(&s.text).into_bytes();
    give(b, "text/html; charset=utf-8", bytes);
}

/// Show HTML of the program's as the page, at the address shown now
/// (about:blank if none), with no navigation events.
pub fn give(b: &Browser, ctype: &str, data: Vec<u8>) {
    let st = b.st();
    let url = if st.url.is_empty() { alloc::string::String::from("about:blank") } else { show(&st.url) };
    st.quiet += 1;
    st.ready = browser::READYSTATE_LOADING;
    if st.doc != 0 {
        obj(st.doc, 0).st().last = data.clone();
    }
    log!("html at {url}: {} bytes", data.len());
    crate::view::send(b, &["html", &url, ctype, &crate::host::base64(&data)]);
}

fn qi(d: &Doc, iid: *const Guid, out: *mut u32) -> u32 {
    let g = guid_at(iid);
    let off = if g == IID_IUNKNOWN || g == IID_IDISPATCH || g == IID_IHTMLDOCUMENT || g == IID_IHTMLDOCUMENT2 {
        0
    } else if g == IID_IPERSIST || g == IID_IPERSISTSTREAMINIT {
        OFF_PSI
    } else if g == IID_ICUSTOMDOC {
        OFF_CUSTOM
    } else {
        log!("Document QueryInterface {}: no", crate::guid_str(&g));
        put(out, 0);
        return E_NOINTERFACE;
    };
    d.refs.fetch_add(1, Ordering::SeqCst);
    put(out, d as *const Doc as u32 + off);
    S_OK
}

fn rel(d: &Doc) -> u32 {
    let n = d.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(d as *const Doc as *mut Doc) });
    }
    n
}

macro_rules! unknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "C" fn $qi(this: u32, iid: *const Guid, out: *mut u32) -> u32 {
            qi(obj(this, $off), iid, out)
        }
        unsafe extern "C" fn $ar(this: u32) -> u32 {
            obj(this, $off).refs.fetch_add(1, Ordering::SeqCst) + 1
        }
        unsafe extern "C" fn $rel(this: u32) -> u32 {
            rel(obj(this, $off))
        }
    };
}

unknown!(doc_qi, doc_ar, doc_rel, 0);
unknown!(dpsi_qi, dpsi_ar, dpsi_rel, OFF_PSI);
unknown!(cd_qi, cd_ar, cd_rel, OFF_CUSTOM);

unsafe extern "C" fn notimpl() -> u32 {
    E_NOTIMPL
}
unsafe extern "C" fn ok() -> u32 {
    S_OK
}
unsafe extern "C" fn sfalse() -> u32 {
    S_FALSE
}

// ---- IHTMLDocument2 ----

fn bstr_out(out: *mut u32, s: &[u16]) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, bstr(s));
    S_OK
}

fn title(d: &Doc) -> Wide {
    d.browser().map(|b| b.st().title.clone()).unwrap_or_default()
}

fn url(d: &Doc) -> Wide {
    d.browser().map(|b| b.st().url.clone()).unwrap_or_default()
}

fn ready(d: &Doc) -> &'static str {
    match d.browser().map(|b| b.st().ready) {
        Some(browser::READYSTATE_COMPLETE) => "complete",
        Some(browser::READYSTATE_LOADING) => "loading",
        _ => "uninitialized",
    }
}

unsafe extern "C" fn get_title(this: u32, out: *mut u32) -> u32 {
    bstr_out(out, &title(obj(this, 0)))
}

unsafe extern "C" fn put_title(_this: u32, _t: u32) -> u32 {
    S_OK
}

unsafe extern "C" fn get_ready(this: u32, out: *mut u32) -> u32 {
    bstr_out(out, &w(ready(obj(this, 0))))
}

unsafe extern "C" fn get_url(this: u32, out: *mut u32) -> u32 {
    bstr_out(out, &url(obj(this, 0)))
}

unsafe extern "C" fn put_url(this: u32, u: u32) -> u32 {
    match obj(this, 0).browser() {
        Some(b) => browser::navigate_to(b, bstr_text(u)),
        None => E_FAIL,
    }
}

/// Text written: the page shows it at the next flush (once the program's
/// writes of this moment are done) or at close().
fn write(d: &Doc, text: &[u16], line: bool) -> u32 {
    let s = d.st();
    if !s.open {
        s.text.clear();
        s.open = true;
    }
    s.text.extend_from_slice(text);
    if line {
        s.text.push(b'\n' as u16);
    }
    s.pending = true;
    if let Some(b) = d.browser() {
        if !crate::view::post_flush(b) {
            flush(b);
        }
    }
    S_OK
}

/// The strings of a SAFEARRAY of VARIANTs, one after the other.
fn array_text(sa: u32) -> Wide {
    let mut t = Wide::new();
    if sa == 0 {
        return t;
    }
    unsafe {
        let dims = *(sa as *const u16);
        let size = *((sa + 4) as *const u32);
        let data = *((sa + 12) as *const u32);
        let count = *((sa + 16) as *const u32);
        if dims != 1 || size != 16 || data == 0 {
            return t;
        }
        for i in 0..count {
            if let Some(s) = var_text((data + i * 16) as *const Variant) {
                t.extend_from_slice(&s);
            }
        }
    }
    t
}

unsafe extern "C" fn doc_write(this: u32, sa: u32) -> u32 {
    write(obj(this, 0), &array_text(sa), false)
}

unsafe extern "C" fn doc_writeln(this: u32, sa: u32) -> u32 {
    write(obj(this, 0), &array_text(sa), true)
}

fn open(d: &Doc) {
    let s = d.st();
    s.text.clear();
    s.open = true;
    s.pending = true;
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn doc_open(this: u32, _url: u32, _n0: u32, _n1: u32, _n2: u32, _n3: u32, _f0: u32, _f1: u32, _f2: u32, _f3: u32, _r0: u32, _r1: u32, _r2: u32, _r3: u32, out: *mut u32) -> u32 {
    let d = obj(this, 0);
    open(d);
    if !out.is_null() {
        d.refs.fetch_add(1, Ordering::SeqCst);
        put(out, this);
    }
    S_OK
}

fn close(d: &Doc) -> u32 {
    d.st().open = false;
    if let Some(b) = d.browser() {
        flush(b);
    }
    S_OK
}

unsafe extern "C" fn doc_close(this: u32) -> u32 {
    close(obj(this, 0))
}

// ---- IDispatch ----

const NAMES: &[(&str, i32)] = &[("write", 1054), ("writeln", 1055), ("open", 1056), ("close", 1057), ("clear", 1058), ("title", 1012), ("URL", 1025), ("readyState", 1018)];

unsafe extern "C" fn doc_tic(_this: u32, n: *mut u32) -> u32 {
    put(n, 0);
    S_OK
}

unsafe extern "C" fn doc_ids(_this: u32, _iid: u32, names: *const u32, n: u32, _lcid: u32, ids: *mut i32) -> u32 {
    let mut r = S_OK;
    for i in 0..n as usize {
        let name = show(&wide(unsafe { *names.add(i) }));
        let id = NAMES.iter().find(|(k, _)| k.eq_ignore_ascii_case(&name)).map(|p| p.1);
        if id.is_none() {
            log!("Document GetIDsOfNames {name}: unknown");
            r = DISP_E_UNKNOWNNAME;
        }
        unsafe { ids.add(i).write(id.unwrap_or(-1)) };
    }
    r
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn doc_inv(this: u32, id: i32, _iid: u32, _lcid: u32, flags: u32, params: *const [u32; 4], result: *mut Variant, _exc: u32, _argerr: u32) -> u32 {
    let d = obj(this, 0);
    let (args, count) = if params.is_null() { (0, 0) } else { unsafe { ((*params)[0], (*params)[2]) } };
    // The arguments in the order given (DISPPARAMS has them last first).
    let arg = |i: u32| (args + (count - 1 - i) * 16) as *const Variant;
    let put_prop = flags & 4 != 0;
    let mut out = Variant::default();
    let r = match id {
        1054 | 1055 => {
            let mut t = Wide::new();
            for i in 0..count {
                if let Some(s) = var_text(arg(i)) {
                    t.extend_from_slice(&s);
                }
            }
            write(d, &t, id == 1055)
        }
        1056 => {
            open(d);
            d.refs.fetch_add(1, Ordering::SeqCst);
            out = Variant::of(VT_DISPATCH, this);
            S_OK
        }
        1057 => close(d),
        1058 => S_OK,
        1012 if put_prop => S_OK,
        1012 => {
            out = Variant::str(&title(d));
            S_OK
        }
        1025 if put_prop => match (d.browser(), var_text(arg(0))) {
            (Some(b), Some(u)) if count > 0 => browser::navigate_to(b, u),
            _ => E_INVALIDARG,
        },
        1025 => {
            out = Variant::str(&url(d));
            S_OK
        }
        1018 => {
            out = Variant::str(&w(ready(d)));
            S_OK
        }
        _ => DISP_E_MEMBERNOTFOUND,
    };
    put_var(result, out);
    r
}

// ---- IPersistStreamInit ----

unsafe extern "C" fn dpsi_cid(_this: u32, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write_unaligned(CLSID_HTMLDOCUMENT) };
    S_OK
}

/// Load(IStream): the stream's bytes are the page.
unsafe extern "C" fn dpsi_load(this: u32, stream: u32) -> u32 {
    let d = obj(this, OFF_PSI);
    if stream == 0 {
        return E_POINTER;
    }
    let mut data = Vec::new();
    let mut buf = alloc::vec![0u8; 16384];
    loop {
        let mut n = 0u32;
        // ISequentialStream::Read(pv, cb, pcbRead)
        let r = call(stream, 3, &[buf.as_mut_ptr() as u32, buf.len() as u32, &mut n as *mut u32 as u32]);
        if failed(r) {
            return r;
        }
        data.extend_from_slice(&buf[..n as usize]);
        if n == 0 || r == S_FALSE {
            break;
        }
    }
    let s = d.st();
    s.open = false;
    s.pending = false;
    s.text.clear();
    match d.browser() {
        Some(b) => {
            give(b, "text/html", data);
            S_OK
        }
        None => E_FAIL,
    }
}

/// Save(IStream, clear dirty): the HTML last given.
unsafe extern "C" fn dpsi_save(this: u32, stream: u32, _clear: u32) -> u32 {
    let d = obj(this, OFF_PSI);
    let data = &d.st().last;
    let mut n = 0u32;
    if data.is_empty() {
        return S_OK;
    }
    call(stream, 4, &[data.as_ptr() as u32, data.len() as u32, &mut n as *mut u32 as u32])
}

// ---- ICustomDoc ----

unsafe extern "C" fn cd_set(this: u32, handler: u32) -> u32 {
    if let Some(b) = obj(this, OFF_CUSTOM).browser() {
        log!("SetUIHandler {handler:#x}");
        b.st().ui_handler = Ref::of(handler);
    }
    S_OK
}

com_thunks! {
    __doc_qi => doc_qi, 12;
    __doc_ar => doc_ar, 4;
    __doc_rel => doc_rel, 4;
    __doc_tic => doc_tic, 8;
    __doc_ti => notimpl, 16;
    __doc_ids => doc_ids, 24;
    __doc_inv => doc_inv, 36;
    __doc_ptitle => put_title, 8;
    __doc_title => get_title, 8;
    __doc_rs => get_ready, 8;
    __doc_purl => put_url, 8;
    __doc_url => get_url, 8;
    __doc_write => doc_write, 8;
    __doc_writeln => doc_writeln, 8;
    __doc_open => doc_open, 60;
    __doc_close => doc_close, 4;
    __dn_ok4 => ok, 4;
    __dn8 => notimpl, 8;
    __dn12 => notimpl, 12;
    __dn16 => notimpl, 16;
    __dn20 => notimpl, 20;
    __dn32 => notimpl, 32;
    __dn60 => notimpl, 60;
    __dpsi_qi => dpsi_qi, 12;
    __dpsi_ar => dpsi_ar, 4;
    __dpsi_rel => dpsi_rel, 4;
    __dpsi_cid => dpsi_cid, 8;
    __dpsi_dirty => sfalse, 4;
    __dpsi_load => dpsi_load, 8;
    __dpsi_save => dpsi_save, 12;
    __dpsi_ok4 => ok, 4;
    __cd_qi => cd_qi, 12;
    __cd_ar => cd_ar, 4;
    __cd_rel => cd_rel, 4;
    __cd_set => cd_set, 8;
}

/// IHTMLDocument2 (IDispatch, IHTMLDocument's get_Script, then its own).
static DOC_VTBL: Vtbl<116> = Vtbl([
    __doc_qi, __doc_ar, __doc_rel, __doc_tic, __doc_ti, __doc_ids, __doc_inv, __dn8,
    __dn8, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8,
    __doc_ptitle, __doc_title, __dn8, __dn8, __dn8, __dn8, __doc_rs, __dn8,
    __dn8, __dn8, __dn20, __dn8, __dn20, __dn8, __dn20, __dn8,
    __dn20, __dn8, __dn20, __dn8, __dn8, __dn8, __dn8, __doc_purl,
    __doc_url, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8,
    __dn8, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8, __dn8,
    __dn8, __dn8, __dn8, __doc_write, __doc_writeln, __doc_open, __doc_close, __dn_ok4,
    __dn12, __dn12, __dn12, __dn12, __dn12, __dn12, __dn32, __dn12,
    __dn12, __dn20, __dn8, __dn20, __dn8, __dn20, __dn8, __dn20,
    __dn8, __dn20, __dn8, __dn20, __dn8, __dn20, __dn8, __dn20,
    __dn8, __dn20, __dn8, __dn20, __dn8, __dn20, __dn8, __dn20,
    __dn8, __dn20, __dn8, __dn20, __dn8, __dn20, __dn8, __dn20,
    __dn8, __dn20, __dn8, __dn16, __dn8, __dn8, __dn20, __dn8,
    __dn20, __dn8, __dn8, __dn16,
]);

static PSI_VTBL: Vtbl<9> = Vtbl([__dpsi_qi, __dpsi_ar, __dpsi_rel, __dpsi_cid, __dpsi_dirty, __dpsi_load, __dpsi_save, __dn8, __dpsi_ok4]);

static CUSTOM_VTBL: Vtbl<4> = Vtbl([__cd_qi, __cd_ar, __cd_rel, __cd_set]);
