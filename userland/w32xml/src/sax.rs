//! SAXXMLReader: ISAXXMLReader, with its locator and attributes. The text
//! is parsed as the DOM's is and the tree walked, so a document that is
//! not well-formed gives its error without the events before it. Visual
//! Studio reads its project templates this way.
//!
//! Not here: the IVBSAX* interfaces (Visual Basic's), DTD events and
//! MXXMLWriter.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::com_thunks;
use crate::dom::*;
use crate::parse::Src;

pub const IID_SAXXMLREADER: Guid = guid(0xA4F9_6ED0, 0xF829, 0x476E, [0x81, 0xC0, 0xCD, 0xC7, 0xBD, 0x2A, 0x08, 0x02]);
pub const IID_SAXLOCATOR: Guid = guid(0x9B7E_472A, 0x0DE4, 0x4640, [0xBF, 0xF3, 0x84, 0xD3, 0x8A, 0x05, 0x1C, 0x31]);
pub const IID_SAXATTRIBUTES: Guid = guid(0xF078_ABE1, 0x45D2, 0x4832, [0x91, 0xEA, 0x44, 0x66, 0xCE, 0x2F, 0x25, 0xC9]);
const IID_LEXICAL: Guid = guid(0x7F85_D5F5, 0x47A8, 0x4497, [0xBD, 0xA5, 0x84, 0xBA, 0x04, 0x81, 0x9E, 0xA6]);

const LEXICAL: &str = "http://xml.org/sax/properties/lexical-handler";
const DECL: &str = "http://xml.org/sax/properties/declaration-handler";
const PREFIXES: &str = "http://xml.org/sax/features/namespace-prefixes";
/// The features there are, and what they are at first.
const FEATURES: [(&str, bool); 11] = [
    ("http://xml.org/sax/features/namespaces", true),
    (PREFIXES, true),
    ("http://xml.org/sax/features/external-general-entities", false),
    ("http://xml.org/sax/features/external-parameter-entities", false),
    ("http://xml.org/sax/features/lexical-handler/parameter-entities", false),
    ("preserve-system-identifiers", false),
    ("schema-validation", false),
    ("exhaustive-errors", false),
    ("server-http-request", false),
    ("prohibit-dtd", false),
    ("use-inline-schema", false),
];

/// The handlers: resolver, content, DTD, error (the order of their get
/// and put methods), then the lexical and declaration handlers.
const CONTENT: usize = 1;
const ERROR: usize = 3;
const LEX: usize = 4;
const DECLS: usize = 5;

#[repr(C)]
pub struct Reader {
    h: Hdr,
    handlers: [usize; 6],
    features: Vec<bool>,
    /// Other properties set, by name.
    props: Vec<(String, Variant)>,
    base: Vec<u16>,
    secure_base: Vec<u16>,
}

#[repr(C)]
pub struct Locator {
    h: Hdr,
    line: i32,
    col: i32,
    system: Vec<u16>,
}

struct Attr {
    uri: Vec<u16>,
    local: Vec<u16>,
    qname: Vec<u16>,
    value: Vec<u16>,
}

#[repr(C)]
pub struct Attrs {
    h: Hdr,
    items: Vec<Attr>,
}

/// A wide string with a NUL after it (the lengths leave it out).
fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn len(w: &[u16]) -> usize {
    w.len() - 1
}

fn ptr(w: &[u16]) -> usize {
    w.as_ptr() as usize
}

pub fn new() -> usize {
    let h = Hdr { vtbl: READER_VTBL.0.as_ptr(), refs: 1, tag: T_SAX };
    let features = FEATURES.iter().map(|f| f.1).collect();
    Box::into_raw(Box::new(Reader { h, handlers: [0; 6], features, props: Vec::new(), base: wz(""), secure_base: wz("") })) as usize
}

pub unsafe fn free(p: *mut Hdr) {
    match unsafe { (*p).tag } {
        T_SAX => {
            let mut r = unsafe { Box::from_raw(p as *mut Reader) };
            for x in r.handlers {
                release(x);
            }
            for (_, v) in &mut r.props {
                unsafe { VariantClear(v) };
            }
        }
        T_SAX_LOC => drop(unsafe { Box::from_raw(p as *mut Locator) }),
        _ => drop(unsafe { Box::from_raw(p as *mut Attrs) }),
    }
}

// ---- The reader's settings ----

type Me<'a> = &'a mut Reader;

unsafe extern "C" fn get_feature(me: Me, name: usize, out: *mut i16) -> u32 {
    let n = from_bstr(name);
    match FEATURES.iter().position(|f| f.0 == n) {
        Some(i) => put_bool(out, me.features[i]),
        None => err(E_INVALIDARG, &alloc::format!("There is no feature {n}.")),
    }
}

unsafe extern "C" fn put_feature(me: Me, name: usize, v: u32) -> u32 {
    let n = from_bstr(name);
    match FEATURES.iter().position(|f| f.0 == n) {
        Some(i) => {
            me.features[i] = v as u16 != 0;
            S_OK
        }
        None => err(E_INVALIDARG, &alloc::format!("There is no feature {n}.")),
    }
}

fn handler_property(n: &str) -> Option<usize> {
    match n {
        LEXICAL => Some(LEX),
        DECL => Some(DECLS),
        _ => None,
    }
}

unsafe extern "C" fn get_property(me: Me, name: usize, out: *mut Variant) -> u32 {
    let n = from_bstr(name);
    if out.is_null() {
        return E_POINTER;
    }
    if let Some(i) = handler_property(&n) {
        add_ref(me.handlers[i]);
        unsafe { *out = Variant { vt: VT_UNKNOWN, lo: me.handlers[i], ..Default::default() } };
        return S_OK;
    }
    match me.props.iter().find(|p| p.0 == n) {
        Some(p) => {
            unsafe { *out = Variant::default() };
            unsafe { VariantCopy(out, &p.1) }
        }
        None => err(E_INVALIDARG, &alloc::format!("There is no property {n}.")),
    }
}

unsafe extern "C" fn put_property(me: Me, name: usize, v: Variant) -> u32 {
    let n = from_bstr(name);
    if let Some(i) = handler_property(&n) {
        let h = if i == LEX { query(v.unk(), &IID_LEXICAL) } else { 0 };
        release(core::mem::replace(&mut me.handlers[i], h));
        return S_OK;
    }
    // (max-xmldecl-size, max-element-depth, schemas... : kept, not used.)
    let mut c = Variant::default();
    unsafe { VariantCopy(&mut c, &v) };
    match me.props.iter_mut().find(|p| p.0 == n) {
        Some(p) => {
            unsafe { VariantClear(&mut p.1) };
            p.1 = c;
        }
        None => me.props.push((n, c)),
    }
    S_OK
}

fn get_handler(me: Me, i: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    add_ref(me.handlers[i]);
    unsafe { *out = me.handlers[i] };
    S_OK
}

fn put_handler(me: Me, i: usize, h: usize) -> u32 {
    add_ref(h);
    release(core::mem::replace(&mut me.handlers[i], h));
    S_OK
}

unsafe extern "C" fn get_resolver(me: Me, out: *mut usize) -> u32 {
    get_handler(me, 0, out)
}
unsafe extern "C" fn put_resolver(me: Me, h: usize) -> u32 {
    put_handler(me, 0, h)
}
unsafe extern "C" fn get_content(me: Me, out: *mut usize) -> u32 {
    get_handler(me, CONTENT, out)
}
unsafe extern "C" fn put_content(me: Me, h: usize) -> u32 {
    put_handler(me, CONTENT, h)
}
unsafe extern "C" fn get_dtd(me: Me, out: *mut usize) -> u32 {
    get_handler(me, 2, out)
}
unsafe extern "C" fn put_dtd(me: Me, h: usize) -> u32 {
    put_handler(me, 2, h)
}
unsafe extern "C" fn get_error(me: Me, out: *mut usize) -> u32 {
    get_handler(me, ERROR, out)
}
unsafe extern "C" fn put_error(me: Me, h: usize) -> u32 {
    put_handler(me, ERROR, h)
}

unsafe extern "C" fn get_base(me: Me, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = ptr(&me.base) };
    S_OK
}
unsafe extern "C" fn put_base(me: Me, s: usize) -> u32 {
    me.base = wz(&from_bstr(s));
    S_OK
}
unsafe extern "C" fn get_secure_base(me: Me, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = ptr(&me.secure_base) };
    S_OK
}
unsafe extern "C" fn put_secure_base(me: Me, s: usize) -> u32 {
    me.secure_base = wz(&from_bstr(s));
    S_OK
}

// ---- Parsing ----

unsafe extern "C" fn parse(me: Me, v: Variant) -> u32 {
    match crate::docm::source(&v) {
        Ok((text, url)) => run(me, &text, &url),
        Err((code, why, _)) => fatal(me, code, &why, 0, 0, ""),
    }
}

unsafe extern "C" fn parse_url(me: Me, url: usize) -> u32 {
    let url = from_bstr(url);
    match crate::docm::source(&Variant { vt: VT_BSTR, lo: ptr(&wz(&url)), ..Default::default() }) {
        Ok((text, url)) => run(me, &text, &url),
        Err((code, why, _)) => fatal(me, code, &why, 0, 0, &url),
    }
}

fn new_locator(url: &str) -> usize {
    Box::into_raw(Box::new(Locator { h: Hdr { vtbl: LOC_VTBL.0.as_ptr(), refs: 1, tag: T_SAX_LOC }, line: 1, col: 1, system: wz(url) })) as usize
}

/// Tells the error handler, and is what parse returns.
fn fatal(me: &Reader, code: u32, why: &str, line: i32, col: i32, url: &str) -> u32 {
    let h = me.handlers[ERROR];
    if h != 0 {
        let loc = new_locator(url);
        let l = unsafe { &mut *(loc as *mut Locator) };
        (l.line, l.col) = (line, col);
        // fatalError(pLocator, pwchErrorMessage, hrErrorCode)
        call(h, 4, &[loc, ptr(&wz(why.trim_end())), code as usize]);
        release(loc);
        return code;
    }
    err(code, why.trim_end())
}

/// Calls a handler's method.
#[cfg(target_arch = "x86")]
fn call(obj: usize, slot: usize, args: &[usize]) -> u32 {
    let f = unsafe { vfn(obj, slot) } as u32;
    let r: u32;
    // stdcall with the arguments pushed last to first, then the object.
    unsafe {
        core::arch::asm!(
            "push esi",
            "mov esi, esp",
            "2:",
            "test ecx, ecx",
            "jz 3f",
            "dec ecx",
            "push dword ptr [edx + ecx*4]",
            "jmp 2b",
            "3:",
            "push edi",
            "call eax",
            "mov esp, esi",
            "pop esi",
            inlateout("eax") f => r,
            inlateout("ecx") args.len() as u32 => _,
            inlateout("edx") args.as_ptr() as u32 => _,
            in("edi") obj,
            clobber_abi("C"),
        )
    };
    r
}

#[cfg(target_arch = "x86_64")]
fn call(obj: usize, slot: usize, args: &[usize]) -> u32 {
    let mut all = alloc::vec![obj];
    all.extend_from_slice(args);
    unsafe { call_words(vfn(obj, slot), &all) }
}

struct Walk<'a> {
    d: &'a Doc,
    src: &'a Src,
    content: usize,
    lex: usize,
    /// The locator, and where in the text it is.
    loc: usize,
    at: usize,
    prefixes: bool,
}

fn run(me: &Reader, text: &str, url: &str) -> u32 {
    let mut d = Doc::new();
    d.preserve_ws = true;
    d.url = url.into();
    let src = match crate::parse::parse_src(&mut d, text, url) {
        Ok(s) => s,
        Err(e) => return fatal(me, e.code, &e.reason, e.line, e.linepos, url),
    };
    let (content, lex) = (me.handlers[CONTENT], me.handlers[LEX]);
    // (A handler may replace itself meanwhile.)
    add_ref(content);
    add_ref(lex);
    let loc = new_locator(url);
    let prefixes = FEATURES.iter().position(|f| f.0 == PREFIXES).is_some_and(|i| me.features[i]);
    let mut w = Walk { d: &d, src: &src, content, lex, loc, at: 0, prefixes };
    let r = w.document();
    let (line, col) = unsafe { ((*(loc as *const Locator)).line, (*(loc as *const Locator)).col) };
    release(loc);
    release(content);
    release(lex);
    match r {
        Ok(()) => S_OK,
        // A handler that fails ends it.
        Err(hr) => fatal(me, hr, "The handler stopped the parsing.", line, col, url),
    }
}

type W = Result<(), u32>;

impl Walk<'_> {
    fn tell(&self, slot: usize, args: &[usize]) -> W {
        if self.content == 0 {
            return Ok(());
        }
        ok(call(self.content, slot, args))
    }

    fn tell_lex(&self, slot: usize, args: &[usize]) -> W {
        if self.lex == 0 {
            return Ok(());
        }
        ok(call(self.lex, slot, args))
    }

    /// The locator goes to a node's start (after its start tag) or end.
    fn go(&mut self, n: usize, end: bool) {
        let Ok(i) = self.src.pos.binary_search_by_key(&n, |p| p.0) else { return };
        let (_, a, b) = self.src.pos[i];
        let to = if end { b } else { a } as usize;
        let l = unsafe { &mut *(self.loc as *mut Locator) };
        (self.at, l.line, l.col) = self.src.step(self.at, l.line, l.col, to);
    }

    fn document(&mut self) -> W {
        self.tell(3, &[self.loc])?;
        self.tell(4, &[])?;
        for &c in &self.d.nodes[0].children {
            self.node(c)?;
        }
        self.tell(5, &[])
    }

    fn node(&mut self, n: usize) -> W {
        let nd = &self.d.nodes[n];
        match nd.kind {
            ELEMENT => self.element(n),
            TEXT => {
                self.go(n, true);
                let t = wz(&nd.value);
                if len(&t) == 0 { Ok(()) } else { self.tell(10, &[ptr(&t), len(&t)]) }
            }
            CDATA => {
                let t = wz(&nd.value);
                self.tell_lex(7, &[])?;
                self.tell(10, &[ptr(&t), len(&t)])?;
                self.tell_lex(8, &[])
            }
            COMMENT => {
                let t = wz(&nd.value);
                self.tell_lex(9, &[ptr(&t), len(&t)])
            }
            // (The xml declaration is none.)
            PI if nd.name != "xml" => {
                let (t, v) = (wz(&nd.name), wz(&nd.value));
                self.tell(12, &[ptr(&t), len(&t), ptr(&v), len(&v)])
            }
            ENTITY_REF => {
                let t = wz(&nd.name);
                if nd.children.is_empty() {
                    return self.tell(13, &[ptr(&t), len(&t)]);
                }
                self.tell_lex(5, &[ptr(&t), len(&t)])?;
                for &c in &nd.children {
                    self.node(c)?;
                }
                self.tell_lex(6, &[ptr(&t), len(&t)])
            }
            DOCTYPE => {
                let (t, e) = (wz(&nd.name), wz(""));
                self.tell_lex(3, &[ptr(&t), len(&t), ptr(&e), 0, ptr(&e), 0])?;
                self.tell_lex(4, &[])
            }
            _ => Ok(()),
        }
    }

    fn element(&mut self, n: usize) -> W {
        self.go(n, false);
        let nd = &self.d.nodes[n];
        let mut items = Vec::new();
        let mut maps: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
        for &a in &nd.attrs {
            let at = &self.d.nodes[a];
            let decl = if at.name == "xmlns" { Some("") } else { at.name.strip_prefix("xmlns:") };
            if let Some(p) = decl {
                maps.push((wz(p), wz(&at.value)));
                if !self.prefixes {
                    continue;
                }
            }
            items.push(Attr {
                // (A declaration is in no namespace here, and has no local name.)
                uri: wz(if decl.is_some() { "" } else { &at.ns }),
                local: wz(if decl.is_some() { "" } else { at.name.rsplit(':').next().unwrap_or("") }),
                qname: wz(&at.name),
                value: wz(&at.value),
            });
        }
        for (p, u) in &maps {
            self.tell(6, &[ptr(p), len(p), ptr(u), len(u)])?;
        }
        let (uri, local, q) = (wz(&nd.ns), wz(&self.d.base_name(n)), wz(&nd.name));
        let name = [ptr(&uri), len(&uri), ptr(&local), len(&local), ptr(&q), len(&q)];
        let attrs = Box::into_raw(Box::new(Attrs { h: Hdr { vtbl: ATTRS_VTBL.0.as_ptr(), refs: 1, tag: T_SAX_ATTRS }, items })) as usize;
        let mut args = name.to_vec();
        args.push(attrs);
        let r = self.tell(8, &args);
        release(attrs);
        r?;
        for &c in &nd.children {
            self.node(c)?;
        }
        self.go(n, true);
        self.tell(9, &name)?;
        for (p, _) in maps.iter().rev() {
            self.tell(7, &[ptr(p), len(p)])?;
        }
        Ok(())
    }
}

fn ok(hr: u32) -> W {
    if (hr as i32) < 0 { Err(hr) } else { Ok(()) }
}

// ---- ISAXLocator ----

unsafe extern "C" fn loc_column(me: &Locator, out: *mut i32) -> u32 {
    put_i32(out, me.col)
}
unsafe extern "C" fn loc_line(me: &Locator, out: *mut i32) -> u32 {
    put_i32(out, me.line)
}
unsafe extern "C" fn loc_public(_me: &Locator, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    S_OK
}
unsafe extern "C" fn loc_system(me: &Locator, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = ptr(&me.system) };
    S_OK
}

// ---- ISAXAttributes ----

const URI: usize = 0;
const LOCAL: usize = 1;
const QNAME: usize = 2;
const TYPE: usize = 3;
const VALUE: usize = 4;

static CDATA_TYPE: [u16; 6] = [b'C' as u16, b'D' as u16, b'A' as u16, b'T' as u16, b'A' as u16, 0];

/// A string of attribute `i` and its length.
fn give(me: &Attrs, i: Option<usize>, what: usize, p: *mut usize, n: *mut u32) -> u32 {
    let Some(a) = i.and_then(|i| me.items.get(i)) else { return E_INVALIDARG };
    let w: &[u16] = match what {
        URI => &a.uri,
        LOCAL => &a.local,
        QNAME => &a.qname,
        TYPE => &CDATA_TYPE,
        _ => &a.value,
    };
    if p.is_null() || n.is_null() {
        return E_POINTER;
    }
    unsafe {
        *p = ptr(w);
        *n = len(w) as u32;
    }
    S_OK
}

/// Is the string at `p` (`n` characters) `w`?
fn same(w: &[u16], p: usize, n: u32) -> bool {
    n as usize == len(w) && (n == 0 || p != 0 && unsafe { core::slice::from_raw_parts(p as *const u16, n as usize) } == &w[..n as usize])
}

fn by_name(me: &Attrs, uri: usize, nu: u32, local: usize, nl: u32) -> Option<usize> {
    me.items.iter().position(|a| same(&a.uri, uri, nu) && same(&a.local, local, nl))
}

fn by_qname(me: &Attrs, q: usize, n: u32) -> Option<usize> {
    me.items.iter().position(|a| same(&a.qname, q, n))
}

unsafe extern "C" fn at_length(me: &Attrs, out: *mut i32) -> u32 {
    put_i32(out, me.items.len() as i32)
}
unsafe extern "C" fn at_uri(me: &Attrs, i: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, Some(i as usize), URI, p, n)
}
unsafe extern "C" fn at_local(me: &Attrs, i: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, Some(i as usize), LOCAL, p, n)
}
unsafe extern "C" fn at_qname(me: &Attrs, i: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, Some(i as usize), QNAME, p, n)
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn at_name(me: &Attrs, i: u32, u: *mut usize, nu: *mut u32, l: *mut usize, nl: *mut u32, q: *mut usize, nq: *mut u32) -> u32 {
    for (what, p, n) in [(URI, u, nu), (LOCAL, l, nl), (QNAME, q, nq)] {
        let r = give(me, Some(i as usize), what, p, n);
        if r != S_OK {
            return r;
        }
    }
    S_OK
}
fn put_index(i: Option<usize>, out: *mut i32) -> u32 {
    match i {
        Some(i) => put_i32(out, i as i32),
        None => E_INVALIDARG,
    }
}
unsafe extern "C" fn at_index_name(me: &Attrs, u: usize, nu: u32, l: usize, nl: u32, out: *mut i32) -> u32 {
    put_index(by_name(me, u, nu, l, nl), out)
}
unsafe extern "C" fn at_index_qname(me: &Attrs, q: usize, n: u32, out: *mut i32) -> u32 {
    put_index(by_qname(me, q, n), out)
}
unsafe extern "C" fn at_type(me: &Attrs, i: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, Some(i as usize), TYPE, p, n)
}
unsafe extern "C" fn at_type_name(me: &Attrs, u: usize, nu: u32, l: usize, nl: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, by_name(me, u, nu, l, nl), TYPE, p, n)
}
unsafe extern "C" fn at_type_qname(me: &Attrs, q: usize, nq: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, by_qname(me, q, nq), TYPE, p, n)
}
unsafe extern "C" fn at_value(me: &Attrs, i: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, Some(i as usize), VALUE, p, n)
}
unsafe extern "C" fn at_value_name(me: &Attrs, u: usize, nu: u32, l: usize, nl: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, by_name(me, u, nu, l, nl), VALUE, p, n)
}
unsafe extern "C" fn at_value_qname(me: &Attrs, q: usize, nq: u32, p: *mut usize, n: *mut u32) -> u32 {
    give(me, by_qname(me, q, nq), VALUE, p, n)
}

com_thunks! {
    __sx_get_feature => get_feature, 12;
    __sx_put_feature => put_feature, 12;
    __sx_get_property => get_property, 12;
    __sx_put_property => put_property, 24;
    __sx_get_resolver => get_resolver, 8;
    __sx_put_resolver => put_resolver, 8;
    __sx_get_content => get_content, 8;
    __sx_put_content => put_content, 8;
    __sx_get_dtd => get_dtd, 8;
    __sx_put_dtd => put_dtd, 8;
    __sx_get_error => get_error, 8;
    __sx_put_error => put_error, 8;
    __sx_get_base => get_base, 8;
    __sx_put_base => put_base, 8;
    __sx_get_secure_base => get_secure_base, 8;
    __sx_put_secure_base => put_secure_base, 8;
    __sx_parse => parse, 20;
    __sx_parse_url => parse_url, 8;
    __sx_loc_column => loc_column, 8;
    __sx_loc_line => loc_line, 8;
    __sx_loc_public => loc_public, 8;
    __sx_loc_system => loc_system, 8;
    __sx_at_length => at_length, 8;
    __sx_at_uri => at_uri, 16;
    __sx_at_local => at_local, 16;
    __sx_at_qname => at_qname, 16;
    __sx_at_name => at_name, 32;
    __sx_at_index_name => at_index_name, 24;
    __sx_at_index_qname => at_index_qname, 16;
    __sx_at_type => at_type, 16;
    __sx_at_type_name => at_type_name, 28;
    __sx_at_type_qname => at_type_qname, 20;
    __sx_at_value => at_value, 16;
    __sx_at_value_name => at_value_name, 28;
    __sx_at_value_qname => at_value_qname, 20;
}

#[rustfmt::skip]
static READER_VTBL: Vtbl<21> = Vtbl([
    __x_qi, __x_addref, __x_release,
    __sx_get_feature, __sx_put_feature, __sx_get_property, __sx_put_property,
    __sx_get_resolver, __sx_put_resolver, __sx_get_content, __sx_put_content,
    __sx_get_dtd, __sx_put_dtd, __sx_get_error, __sx_put_error,
    __sx_get_base, __sx_put_base, __sx_get_secure_base, __sx_put_secure_base,
    __sx_parse, __sx_parse_url,
]);
static LOC_VTBL: Vtbl<7> = Vtbl([__x_qi, __x_addref, __x_release, __sx_loc_column, __sx_loc_line, __sx_loc_public, __sx_loc_system]);
#[rustfmt::skip]
static ATTRS_VTBL: Vtbl<16> = Vtbl([
    __x_qi, __x_addref, __x_release,
    __sx_at_length, __sx_at_uri, __sx_at_local, __sx_at_qname, __sx_at_name,
    __sx_at_index_name, __sx_at_index_qname,
    __sx_at_type, __sx_at_type_name, __sx_at_type_qname,
    __sx_at_value, __sx_at_value_name, __sx_at_value_qname,
]);
