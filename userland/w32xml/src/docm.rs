//! IXMLDOMDocument, IXMLDOMDocument2 and IXMLDOMDocument3: creating
//! nodes, load and loadXML (a file, a URL, a stream, bytes, another
//! document), save, and the document's properties.

use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::dom::*;
use crate::lists;
use crate::node::{arg_node, cat, ret_node, COMMON};
use crate::com_thunks;

type This = *mut NodeObj;

fn me<'a>(this: This) -> (&'a mut Doc, *mut Doc) {
    let o = unsafe { &*this };
    (unsafe { &mut *o.doc }, o.doc)
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: u32, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, read: *mut u32, ov: u32) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, buf: *const u8, n: u32, written: *mut u32, ov: u32) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
}

const INVALID_HANDLE: u32 = 0xFFFF_FFFF;

/// A file name from a path or a file: URL.
fn file_name(url: &str) -> String {
    let mut p = url;
    let mut is_url = false;
    for pre in ["file:///", "file://", "file:"] {
        if p.len() >= pre.len() && p[..pre.len()].eq_ignore_ascii_case(pre) {
            p = &p[pre.len()..];
            is_url = true;
            break;
        }
    }
    let mut s = String::new();
    let mut i = 0;
    while i < p.len() {
        // %20 and friends, in a URL.
        if is_url && p.as_bytes()[i] == b'%' && i + 2 < p.len() {
            if let Ok(v) = u8::from_str_radix(&p[i + 1..i + 3], 16) {
                s.push(v as char);
                i += 3;
                continue;
            }
        }
        let c = p[i..].chars().next().unwrap();
        s.push(if c == '/' { '\\' } else { c });
        i += c.len_utf8();
    }
    s
}

pub fn read_file(path: &str) -> Option<Vec<u8>> {
    let mut w: Vec<u16> = file_name(path).encode_utf16().collect();
    w.push(0);
    let h = unsafe { CreateFileW(w.as_ptr(), 0x8000_0000, 1, 0, 3, 0x80, 0) };
    if h == INVALID_HANDLE {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 65536];
    loop {
        let mut n = 0u32;
        if unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, 0) } == 0 || n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { CloseHandle(h) };
    Some(out)
}

fn write_file(path: &str, data: &[u8]) -> bool {
    let mut w: Vec<u16> = file_name(path).encode_utf16().collect();
    w.push(0);
    let h = unsafe { CreateFileW(w.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0) };
    if h == INVALID_HANDLE {
        return false;
    }
    let mut n = 0u32;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut n, 0) } != 0 && n as usize == data.len();
    unsafe { CloseHandle(h) };
    ok
}

/// All of an IStream's (or ISequentialStream's) bytes.
fn read_stream(unk: u32) -> Option<Vec<u8>> {
    let mut s = query(unk, &IID_ISTREAM);
    if s == 0 {
        s = query(unk, &IID_ISEQSTREAM);
    }
    if s == 0 {
        return None;
    }
    let read: unsafe extern "stdcall" fn(u32, *mut u8, u32, *mut u32) -> u32 = unsafe { core::mem::transmute(vfn(s, 3)) };
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 16384];
    loop {
        let mut n = 0u32;
        let r = unsafe { read(s, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if (r as i32) < 0 || n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
    release(s);
    Some(out)
}

pub fn write_stream(unk: u32, data: &[u8]) -> bool {
    let mut s = query(unk, &IID_ISTREAM);
    if s == 0 {
        s = query(unk, &IID_ISEQSTREAM);
    }
    if s == 0 {
        return false;
    }
    let write: unsafe extern "stdcall" fn(u32, *const u8, u32, *mut u32) -> u32 = unsafe { core::mem::transmute(vfn(s, 4)) };
    let mut done = 0usize;
    let mut ok = true;
    while done < data.len() {
        let mut n = 0u32;
        let r = unsafe { write(s, data[done..].as_ptr(), (data.len() - done) as u32, &mut n) };
        if (r as i32) < 0 || n == 0 {
            ok = false;
            break;
        }
        done += n as usize;
    }
    release(s);
    ok
}

fn fire_ready(d: &mut Doc) {
    d.ready = 4;
    let cb = d.onready;
    if cb == 0 {
        return;
    }
    // IDispatch::Invoke(DISPID_VALUE, IID_NULL, 0, DISPATCH_METHOD, {})
    let params = [0u32; 4];
    let null_iid = [0u8; 16];
    let invoke: unsafe extern "stdcall" fn(u32, i32, *const u8, u32, u32, *const u32, u32, u32, u32) -> u32 = unsafe { core::mem::transmute(vfn(cb, 6)) };
    add_ref(cb);
    unsafe { invoke(cb, 0, null_iid.as_ptr(), 0, 1, params.as_ptr(), 0, 0, 0) };
    release(cb);
}

/// Parses text into the document; false (and parseError set) on an error.
pub fn load_text(dp: *mut Doc, text: &str, url: &str) -> bool {
    let d = unsafe { &mut *dp };
    d.url = url.into();
    let ok = match crate::parse::parse_src(d, text, url) {
        Ok(src) => {
            // validateOnParse: its DTD and schemas.
            let v = if d.validate { crate::schema::on_load(dp, &src.pos) } else { Ok(()) };
            match v {
                Ok(()) => {
                    d.err = ParseErr::default();
                    true
                }
                Err(e) => {
                    let pe = src.err(e.code, &e.reason, e.at, url);
                    log(&alloc::format!("w32xml: invalid {:08X} line {} pos {}: {}", pe.code, pe.line, pe.linepos, e.reason));
                    d.clear();
                    d.err = pe;
                    false
                }
            }
        }
        Err(e) => {
            log(&alloc::format!("w32xml: parse error {:08X} line {} pos {}: {}", e.code, e.line, e.linepos, e.reason.trim_end()));
            d.err = e;
            false
        }
    };
    fire_ready(d);
    ok
}

/// The text at a URL or path (a DTD, an entity, a schema).
pub fn fetch_text(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let bytes = if lower.starts_with("http://") || lower.starts_with("https://") { crate::http::fetch(url) } else { read_file(url) }?;
    Some(crate::enc::decode(&bytes))
}

fn load_fail(dp: *mut Doc, code: u32, reason: &str, url: &str) -> bool {
    let d = unsafe { &mut *dp };
    d.clear();
    d.err = ParseErr { code, reason: alloc::format!("{reason}\r\n"), url: url.into(), ..Default::default() };
    log(&alloc::format!("w32xml: load {url:?}: {reason}"));
    fire_ready(d);
    false
}

/// What load's (and the SAX reader's) argument names: a file or URL, a
/// stream, bytes, a document. Its text and URL, or an error's code and
/// text (and URL).
pub fn source(src: &Variant) -> Result<(String, String), (u32, String, String)> {
    let v = src.deref();
    if v.vt == VT_BSTR {
        let url = from_bstr(v.lo);
        return match fetch_text(&url) {
            Some(t) => Ok((t, url)),
            None => Err((0x800C_0006, "The system cannot locate the object specified.".into(), url)),
        };
    }
    if v.vt == VT_ARRAY | VT_UI1 && v.lo != 0 {
        // SAFEARRAY: cDims, fFeatures, cbElements, cLocks, pvData, bounds.
        let sa = v.lo as *const u32;
        let (data, count) = unsafe { (*sa.add(3), *sa.add(4)) };
        let b = unsafe { core::slice::from_raw_parts(data as *const u8, count as usize) };
        return Ok((crate::enc::decode(b), String::new()));
    }
    let unk = v.unk();
    if unk != 0 {
        if let Some((sd, si)) = node_of(unk) {
            if unsafe { (*sd).kind(si) } == DOCUMENT {
                return Ok((crate::ser::xml(unsafe { &*sd }, si, true), String::new()));
            }
        }
        if let Some(b) = read_stream(unk) {
            return Ok((crate::enc::decode(&b), String::new()));
        }
    }
    Err((0x8007_0057, "The parameter is incorrect.".into(), String::new()))
}

/// load.
pub fn load_var(dp: *mut Doc, src: &Variant) -> bool {
    match source(src) {
        Ok((text, url)) => load_text(dp, &text, &url),
        Err((code, why, url)) => load_fail(dp, code, &why, &url),
    }
}

/// The bytes `save` writes.
pub fn saved_bytes(d: &Doc) -> Vec<u8> {
    let text = crate::ser::xml(d, 0, true);
    let enc = d.decl("encoding").unwrap_or_else(|| String::from("UTF-8"));
    crate::enc::encode(&text, &enc)
}

// ---- The methods ----

unsafe extern "C" fn get_doctype(this: This, out: *mut u32) -> u32 {
    let (d, dp) = me(this);
    let t = d.nodes[0].children.iter().copied().find(|&c| d.kind(c) == DOCTYPE).unwrap_or(NONE);
    ret_node(out, dp, t)
}

unsafe extern "C" fn get_implementation(_this: This, out: *mut u32) -> u32 {
    put_obj(out, lists::new_impl())
}

unsafe extern "C" fn get_document_element(this: This, out: *mut u32) -> u32 {
    let (d, dp) = me(this);
    ret_node(out, dp, d.document_element())
}

unsafe extern "C" fn put_document_element(this: This, elem: u32) -> u32 {
    let (_, dp) = me(this);
    let e = match arg_node(elem, dp) {
        Ok(e) => e,
        Err(e) => return e,
    };
    let d = unsafe { &mut *dp };
    if d.kind(e) != ELEMENT {
        return E_INVALIDARG;
    }
    let old = d.document_element();
    if old == e {
        return S_OK;
    }
    d.detach(e);
    if old != NONE {
        let at = d.nodes[0].children.iter().position(|&c| c == old);
        d.detach(old);
        d.insert(0, e, at);
    } else {
        d.insert(0, e, None);
    }
    S_OK
}

fn create(dp: *mut Doc, kind: u8, name: &str, value: &str, out: *mut u32) -> u32 {
    let d = unsafe { &mut *dp };
    let n = d.add(kind, name, value);
    if kind == ATTRIBUTE && (name == "xmlns" || name.starts_with("xmlns:")) {
        d.nodes[n].ns = XMLNS_URI.into();
    }
    ret_node(out, dp, n)
}

/// What is wrong with a (qualified) name: (where, the character), the
/// place `start` when it begins a part (the prefix or the local name).
fn name_fault(s: &str) -> Option<(usize, char, bool)> {
    let mut start = true;
    let mut colon = false;
    for (i, c) in s.char_indices() {
        if start {
            if !(c.is_alphabetic() || c == '_') {
                return Some((i, c, true));
            }
            start = false;
        } else if c == ':' && !colon {
            colon = true;
            start = true;
        } else if !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')) {
            return Some((i, c, false));
        }
    }
    if start && !s.is_empty() {
        // Ends with its colon.
        return Some((s.len() - 1, ':', false));
    }
    None
}

/// A name MSXML would not take: its error.
pub fn name_err(s: &str) -> Option<u32> {
    if s.is_empty() {
        return Some(err(E_FAIL, "This name may not be empty."));
    }
    let (i, c, start) = name_fault(s)?;
    let msg = if start {
        alloc::format!("This name may not begin with the '{c}' character:\r\n\r\n{}-->{}<--", &s[..i], &s[i..])
    } else {
        alloc::format!("This name may not contain the '{c}' character:\r\n\r\n{}-->{c}<--{}", &s[..i], &s[i + c.len_utf8()..])
    };
    Some(err(E_FAIL, &msg))
}

unsafe extern "C" fn create_element(this: This, name: u32, out: *mut u32) -> u32 {
    let (_, dp) = me(this);
    let name = from_bstr(name);
    if let Some(e) = name_err(&name) {
        return e;
    }
    create(dp, ELEMENT, &name, "", out)
}

unsafe extern "C" fn create_fragment(this: This, out: *mut u32) -> u32 {
    create(me(this).1, FRAGMENT, "", "", out)
}

unsafe extern "C" fn create_text(this: This, s: u32, out: *mut u32) -> u32 {
    create(me(this).1, TEXT, "", &from_bstr(s), out)
}

unsafe extern "C" fn create_comment(this: This, s: u32, out: *mut u32) -> u32 {
    create(me(this).1, COMMENT, "", &from_bstr(s), out)
}

unsafe extern "C" fn create_cdata(this: This, s: u32, out: *mut u32) -> u32 {
    create(me(this).1, CDATA, "", &from_bstr(s), out)
}

unsafe extern "C" fn create_pi(this: This, target: u32, data: u32, out: *mut u32) -> u32 {
    let target = from_bstr(target);
    if let Some(e) = name_err(&target) {
        return e;
    }
    create(me(this).1, PI, &target, &from_bstr(data), out)
}

unsafe extern "C" fn create_attribute(this: This, name: u32, out: *mut u32) -> u32 {
    let name = from_bstr(name);
    if let Some(e) = name_err(&name) {
        return e;
    }
    create(me(this).1, ATTRIBUTE, &name, "", out)
}

unsafe extern "C" fn create_entity_ref(this: This, name: u32, out: *mut u32) -> u32 {
    let name = from_bstr(name);
    if let Some(e) = name_err(&name) {
        return e;
    }
    create(me(this).1, ENTITY_REF, &name, "", out)
}

unsafe extern "C" fn get_elements_by_tag(this: This, name: u32, out: *mut u32) -> u32 {
    let (d, dp) = me(this);
    let v = d.elements_by_name(0, &from_bstr(name));
    put_obj(out, lists::new_static(dp, v))
}

unsafe extern "C" fn create_node(this: This, ty: Variant, name: u32, ns: u32, out: *mut u32) -> u32 {
    let (_, dp) = me(this);
    let kind = match ty.to_i32() {
        Some(k) => k as u8,
        None => match ty.to_string() {
            Some(s) => match (1u8..=12).find(|&k| crate::node::type_string(k).eq_ignore_ascii_case(&s)) {
                Some(k) => k,
                None => return err(E_INVALIDARG, "The node type is not valid for createNode."),
            },
            None => return err(E_INVALIDARG, "The node type is not valid for createNode."),
        },
    };
    let name = from_bstr(name);
    let ns = from_bstr(ns);
    match kind {
        ELEMENT | ATTRIBUTE | PI | ENTITY_REF => {
            if let Some(e) = name_err(&name) {
                return e;
            }
        }
        TEXT | CDATA | COMMENT | FRAGMENT => {}
        _ => return err(E_INVALIDARG, "The node type is not valid for createNode."),
    }
    let d = unsafe { &mut *dp };
    let n = d.add(kind, if matches!(kind, TEXT | CDATA | COMMENT | FRAGMENT) { "" } else { &name }, "");
    if matches!(kind, ELEMENT | ATTRIBUTE) {
        d.nodes[n].ns = if kind == ATTRIBUTE && (name == "xmlns" || name.starts_with("xmlns:")) { XMLNS_URI.into() } else { ns };
    }
    ret_node(out, dp, n)
}

unsafe extern "C" fn node_from_id(this: This, id: u32, out: *mut u32) -> u32 {
    let (d, dp) = me(this);
    ret_node(out, dp, crate::schema::find_id(d, &from_bstr(id)))
}

unsafe extern "C" fn load(this: This, src: Variant, out: *mut i16) -> u32 {
    let (_, dp) = me(this);
    let ok = load_var(dp, &src);
    put_bool(out, ok);
    if ok { S_OK } else { S_FALSE }
}

unsafe extern "C" fn get_ready_state(this: This, out: *mut i32) -> u32 {
    put_i32(out, me(this).0.ready)
}

unsafe extern "C" fn get_parse_error(this: This, out: *mut u32) -> u32 {
    put_obj(out, lists::new_err(&me(this).0.err))
}

unsafe extern "C" fn get_url(this: This, out: *mut u32) -> u32 {
    let d = me(this).0;
    if d.url.is_empty() {
        return put_obj(out, 0);
    }
    put_bstr(out, &d.url)
}

unsafe extern "C" fn get_async(this: This, out: *mut i16) -> u32 {
    put_bool(out, me(this).0.async_)
}
unsafe extern "C" fn put_async(this: This, v: i32) -> u32 {
    me(this).0.async_ = v as i16 != 0;
    S_OK
}
unsafe extern "C" fn abort(_this: This) -> u32 {
    S_OK
}

unsafe extern "C" fn load_xml(this: This, s: u32, out: *mut i16) -> u32 {
    let (_, dp) = me(this);
    let ok = load_text(dp, &from_bstr(s), "");
    put_bool(out, ok);
    if ok { S_OK } else { S_FALSE }
}

unsafe extern "C" fn save(this: This, dest: Variant) -> u32 {
    let (d, dp) = me(this);
    let v = dest.deref();
    if v.vt == VT_BSTR {
        let path = from_bstr(v.lo);
        if path.is_empty() {
            return err(E_INVALIDARG, "The parameter is incorrect.");
        }
        if write_file(&path, &saved_bytes(d)) {
            return S_OK;
        }
        return err(0x8007_0005, &alloc::format!("Access is denied: the document could not be saved to {path}."));
    }
    let unk = v.unk();
    if unk == 0 {
        return E_INVALIDARG;
    }
    if let Some((td, ti)) = node_of(unk) {
        if td == dp {
            return S_OK;
        }
        if unsafe { (*td).kind(ti) } == DOCUMENT {
            let t = unsafe { &mut *td };
            t.clear();
            for k in d.nodes[0].children.clone() {
                let c = t.copy_from(d, k, true);
                t.insert(0, c, None);
            }
            t.entities = d.entities.clone();
            t.dtd = d.dtd.clone();
            return S_OK;
        }
        return err(E_INVALIDARG, "The destination must be a file name, a DOM document or a stream.");
    }
    if write_stream(unk, &saved_bytes(d)) { S_OK } else { err(E_INVALIDARG, "The destination must be a file name, a DOM document or a stream.") }
}

unsafe extern "C" fn get_validate(this: This, out: *mut i16) -> u32 {
    put_bool(out, me(this).0.validate)
}
unsafe extern "C" fn put_validate(this: This, v: i32) -> u32 {
    me(this).0.validate = v as i16 != 0;
    S_OK
}
unsafe extern "C" fn get_resolve(this: This, out: *mut i16) -> u32 {
    put_bool(out, me(this).0.resolve_ext)
}
unsafe extern "C" fn put_resolve(this: This, v: i32) -> u32 {
    me(this).0.resolve_ext = v as i16 != 0;
    S_OK
}
unsafe extern "C" fn get_preserve(this: This, out: *mut i16) -> u32 {
    put_bool(out, me(this).0.preserve_ws)
}
unsafe extern "C" fn put_preserve(this: This, v: i32) -> u32 {
    me(this).0.preserve_ws = v as i16 != 0;
    S_OK
}

unsafe extern "C" fn put_onready(this: This, v: Variant) -> u32 {
    let d = me(this).0;
    let cb = v.unk();
    add_ref(cb);
    let old = core::mem::replace(&mut d.onready, cb);
    release(old);
    S_OK
}

unsafe extern "C" fn put_ignored(_this: This, _v: Variant) -> u32 {
    S_OK
}

unsafe extern "C" fn get_schemas(this: This, out: *mut Variant) -> u32 {
    let s = me(this).0.schemas;
    if s == 0 {
        return put_var(out, Variant::null());
    }
    add_ref(s);
    put_var(out, Variant { vt: VT_DISPATCH, lo: s, ..Default::default() })
}

/// putref_schemas: an XMLSchemaCache (or nothing).
unsafe extern "C" fn put_schemas(this: This, v: Variant) -> u32 {
    let d = me(this).0;
    let p = v.unk();
    if p != 0 && !crate::scoll::is(p) {
        return err(E_INVALIDARG, "The schemas property must be set to an XMLSchemaCache.");
    }
    add_ref(p);
    let old = core::mem::replace(&mut d.schemas, p);
    release(old);
    S_OK
}

/// The namespaces of the schemas the document has.
unsafe extern "C" fn get_namespaces(this: This, out: *mut u32) -> u32 {
    let d = me(this).0;
    let mut v = d.xschemas.clone();
    for x in crate::scoll::items(d.schemas) {
        if !v.iter().any(|(n, _)| *n == x.0) {
            v.push(x);
        }
    }
    put_obj(out, crate::scoll::new(v))
}

/// validate and validateNode: the error (code 0 when it is valid).
fn check(dp: *mut Doc, n: usize, out: *mut u32) -> u32 {
    if unsafe { (*dp).ready } != 4 {
        return err(0x8000_000A, "The document has not finished loading.");
    }
    match crate::schema::check(dp, n) {
        Ok(()) => put_obj(out, lists::new_err(&ParseErr::default())),
        Err(e) => {
            log(&alloc::format!("w32xml: validate {:08X}: {}", e.code, e.reason));
            let pe = ParseErr { code: e.code, reason: alloc::format!("{}\r\n", e.reason), url: unsafe { (*dp).url.clone() }, ..Default::default() };
            put_obj(out, lists::new_err(&pe));
            S_FALSE
        }
    }
}

unsafe extern "C" fn validate(this: This, out: *mut u32) -> u32 {
    check(me(this).1, 0, out)
}

unsafe extern "C" fn set_property(this: This, name: u32, v: Variant) -> u32 {
    let d = me(this).0;
    let name = from_bstr(name);
    let Some(val) = v.to_string() else { return E_INVALIDARG };
    match name.as_str() {
        "SelectionLanguage" => {
            if val != "XPath" && val != "XSLPattern" {
                return err(E_FAIL, "The value of the SelectionLanguage property must be XSLPattern or XPath.");
            }
            d.sel_lang = val;
        }
        "SelectionNamespaces" => {
            d.sel_ns = crate::xpath::parse_ns_decls(&val);
            d.sel_ns_text = val;
        }
        // ServerHTTPRequest, ProhibitDTD, NewParser, AllowDocumentFunction...
        _ => {}
    }
    S_OK
}

unsafe extern "C" fn get_property(this: This, name: u32, out: *mut Variant) -> u32 {
    let d = me(this).0;
    match from_bstr(name).as_str() {
        "SelectionLanguage" => put_var(out, Variant::str(&d.sel_lang)),
        "SelectionNamespaces" => put_var(out, Variant::str(&d.sel_ns_text)),
        _ => err(E_INVALIDARG, "Property name is invalid."),
    }
}

unsafe extern "C" fn validate_node(this: This, node: u32, out: *mut u32) -> u32 {
    let (_, dp) = me(this);
    match node_of(node) {
        Some((nd, n)) if nd == dp => check(dp, n, out),
        _ => err(E_INVALIDARG, "The node is not a node of this document."),
    }
}

unsafe extern "C" fn import_node(this: This, node: u32, deep: i32, out: *mut u32) -> u32 {
    let (d, dp) = me(this);
    let Some((sd, si)) = node_of(node) else { return E_INVALIDARG };
    let n = if sd == dp { d.clone_node(si, deep as i16 != 0) } else { d.copy_from(unsafe { &*sd }, si, deep as i16 != 0) };
    ret_node(out, dp, n)
}

com_thunks! {
    __dc_doctype => get_doctype, 8;
    __dc_impl => get_implementation, 8;
    __dc_get_elem => get_document_element, 8;
    __dc_put_elem => put_document_element, 8;
    __dc_create_elem => create_element, 12;
    __dc_create_frag => create_fragment, 8;
    __dc_create_text => create_text, 12;
    __dc_create_comment => create_comment, 12;
    __dc_create_cdata => create_cdata, 12;
    __dc_create_pi => create_pi, 16;
    __dc_create_attr => create_attribute, 12;
    __dc_create_ref => create_entity_ref, 12;
    __dc_by_tag => get_elements_by_tag, 12;
    __dc_create_node => create_node, 32;
    __dc_from_id => node_from_id, 12;
    __dc_load => load, 24;
    __dc_ready => get_ready_state, 8;
    __dc_parse_error => get_parse_error, 8;
    __dc_url => get_url, 8;
    __dc_get_async => get_async, 8;
    __dc_put_async => put_async, 8;
    __dc_abort => abort, 4;
    __dc_load_xml => load_xml, 12;
    __dc_save => save, 20;
    __dc_get_validate => get_validate, 8;
    __dc_put_validate => put_validate, 8;
    __dc_get_resolve => get_resolve, 8;
    __dc_put_resolve => put_resolve, 8;
    __dc_get_preserve => get_preserve, 8;
    __dc_put_preserve => put_preserve, 8;
    __dc_put_onready => put_onready, 20;
    __dc_put_ignored => put_ignored, 20;
    __dc_get_schemas => get_schemas, 8;
    __dc_put_schemas => put_schemas, 20;
    __dc_namespaces => get_namespaces, 8;
    __dc_validate => validate, 8;
    __dc_set_property => set_property, 24;
    __dc_get_property => get_property, 12;
    __dc_validate_node => validate_node, 12;
    __dc_import => import_node, 16;
}

const DOC: [Fp; 41] = [
    __dc_doctype,
    __dc_impl,
    __dc_get_elem,
    __dc_put_elem,
    __dc_create_elem,
    __dc_create_frag,
    __dc_create_text,
    __dc_create_comment,
    __dc_create_cdata,
    __dc_create_pi,
    __dc_create_attr,
    __dc_create_ref,
    __dc_by_tag,
    __dc_create_node,
    __dc_from_id,
    __dc_load,
    __dc_ready,
    __dc_parse_error,
    __dc_url,
    __dc_get_async,
    __dc_put_async,
    __dc_abort,
    __dc_load_xml,
    __dc_save,
    __dc_get_validate,
    __dc_put_validate,
    __dc_get_resolve,
    __dc_put_resolve,
    __dc_get_preserve,
    __dc_put_preserve,
    __dc_put_onready,
    __dc_put_ignored,
    __dc_put_ignored,
    // IXMLDOMDocument2: namespaces, schemas, putref_schemas, validate,
    // setProperty, getProperty.
    __dc_namespaces,
    __dc_get_schemas,
    __dc_put_schemas,
    __dc_validate,
    __dc_set_property,
    __dc_get_property,
    // IXMLDOMDocument3: validateNode, importNode.
    __dc_validate_node,
    __dc_import,
];

pub static DOC_VTBL: Vtbl<84> = Vtbl(cat(COMMON, DOC));
