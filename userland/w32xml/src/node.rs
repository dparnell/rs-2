//! IXMLDOMNode and the interfaces derived from it (element, attribute,
//! character data, text, PI, document type, entity, notation): one object
//! per node, its vtable the one of its type (each a superset of
//! IXMLDOMNode's). The document's own methods are in docm.rs.

use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::dom::*;
use crate::lists;
use crate::com_thunks;

type This = *mut NodeObj;

fn me<'a>(this: This) -> (&'a mut Doc, usize, *mut Doc) {
    let o = unsafe { &*this };
    (unsafe { &mut *o.doc }, o.idx, o.doc)
}

/// A node argument, made part of this document (copied from another
/// document, out of where it was there).
pub fn arg_node(p: usize, d: *mut Doc) -> Result<usize, u32> {
    let Some((od, oi)) = node_of(p) else { return Err(err(E_INVALIDARG, "The parameter is not a node of this implementation.")) };
    if od == d {
        return Ok(oi);
    }
    let (src, dst) = unsafe { (&mut *od, &mut *d) };
    let n = dst.copy_from(src, oi, true);
    src.detach(oi);
    Ok(n)
}

pub fn ret_node(out: *mut usize, d: *mut Doc, n: usize) -> u32 {
    put_obj(out, node_obj(d, n))
}

// ---- IXMLDOMNode ----

unsafe extern "C" fn get_node_name(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &d.node_name(n))
}

/// A node type as MSXML's messages name it.
pub fn type_upper(k: u8) -> &'static str {
    match k {
        ELEMENT => "ELEMENT",
        ATTRIBUTE => "ATTRIBUTE",
        TEXT => "TEXT",
        CDATA => "CDATA",
        ENTITY_REF => "ENTITYREF",
        ENTITY => "ENTITY",
        PI => "PI",
        COMMENT => "COMMENT",
        DOCUMENT => "DOCUMENT",
        DOCTYPE => "DOCTYPE",
        FRAGMENT => "DOCFRAG",
        _ => "NOTATION",
    }
}

/// "This operation can not be performed with a Node of type ...".
pub fn wrong_type(k: u8) -> u32 {
    err(E_FAIL, &alloc::format!("This operation can not be performed with a Node of type {}.", type_upper(k)))
}

/// Why `child` cannot go under `n`.
fn hierarchy_err(d: &Doc, n: usize, child: usize) -> u32 {
    if d.is_ancestor_or_self(child, n) {
        return err(E_FAIL, "Inserting a Node or its ancestor under itself is not allowed.");
    }
    if d.kind(n) == DOCUMENT && d.kind(child) == ELEMENT {
        return err(E_FAIL, "Only one top level element is allowed in an XML document.");
    }
    wrong_type(d.kind(child))
}

fn has_value(k: u8) -> bool {
    matches!(k, ATTRIBUTE | TEXT | CDATA | COMMENT | PI)
}

unsafe extern "C" fn get_node_value(this: This, out: *mut Variant) -> u32 {
    let (d, n, _) = me(this);
    if has_value(d.kind(n)) {
        put_var(out, Variant::str(&d.nodes[n].value))
    } else {
        put_var(out, Variant::null())
    }
}

unsafe extern "C" fn put_node_value(this: This, v: Variant) -> u32 {
    let (d, n, _) = me(this);
    if !has_value(d.kind(n)) {
        return wrong_type(d.kind(n));
    }
    let Some(s) = v.to_string() else { return E_INVALIDARG };
    d.nodes[n].value = s;
    d.nodes[n].children.clear();
    S_OK
}

unsafe extern "C" fn get_node_type(this: This, out: *mut i32) -> u32 {
    let (d, n, _) = me(this);
    put_i32(out, d.kind(n) as i32)
}

unsafe extern "C" fn get_parent(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    ret_node(out, dp, d.parent(n))
}

unsafe extern "C" fn get_child_nodes(this: This, out: *mut usize) -> u32 {
    let (_, n, dp) = me(this);
    put_obj(out, lists::new_live(dp, n))
}

unsafe extern "C" fn get_first_child(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    ret_node(out, dp, d.nodes[n].children.first().copied().unwrap_or(NONE))
}

unsafe extern "C" fn get_last_child(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    ret_node(out, dp, d.nodes[n].children.last().copied().unwrap_or(NONE))
}

unsafe extern "C" fn get_previous(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let s = d.sibling(n, false);
    ret_node(out, dp, s)
}

unsafe extern "C" fn get_next(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let s = d.sibling(n, true);
    ret_node(out, dp, s)
}

unsafe extern "C" fn get_attributes(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    if d.kind(n) != ELEMENT {
        return put_obj(out, 0);
    }
    put_obj(out, lists::new_map(dp, n))
}

/// Puts `child` under `n` before the child `before` (NONE: at the end).
fn insert_child(d: &mut Doc, n: usize, child: usize, before: usize) -> u32 {
    if !d.can_hold(n, child) {
        // A second document element, text at the top, a loop.
        return hierarchy_err(d, n, child);
    }
    if child == before {
        return S_OK;
    }
    d.detach(child);
    let at = if before == NONE {
        None
    } else {
        match d.nodes[n].children.iter().position(|&c| c == before) {
            Some(i) => Some(i),
            None => return err(E_INVALIDARG, "Insert position Node must be a Child of the Node to insert under."),
        }
    };
    d.insert(n, child, at);
    S_OK
}

unsafe extern "C" fn insert_before(this: This, new: usize, refc: Variant, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let before = if refc.is_null_or_empty() {
        NONE
    } else {
        match node_of(refc.unk()) {
            Some((rd, ri)) if rd == dp && d.nodes[ri].parent == n && d.kind(ri) != ATTRIBUTE => ri,
            _ => return err(E_INVALIDARG, "Insert position Node must be a Child of the Node to insert under."),
        }
    };
    let c = match arg_node(new, dp) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let r = insert_child(unsafe { &mut *dp }, n, c, before);
    if r != S_OK {
        return r;
    }
    let _ = d;
    ret_node(out, dp, c)
}

unsafe extern "C" fn replace_child(this: This, new: usize, old: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let old_i = match node_of(old) {
        Some((od, oi)) if od == dp && d.nodes[oi].parent == n && d.kind(oi) != ATTRIBUTE => oi,
        _ => return err(E_INVALIDARG, "The parameter Node is not a child of this Node."),
    };
    let c = match arg_node(new, dp) {
        Ok(c) => c,
        Err(e) => return e,
    };
    if c == old_i {
        return ret_node(out, dp, old_i);
    }
    // Room for it once the old one is gone.
    let de = d.document_element();
    if !(d.can_hold(n, c) || (d.kind(n) == DOCUMENT && d.kind(c) == ELEMENT && de == old_i && !d.is_ancestor_or_self(c, n))) {
        return hierarchy_err(d, n, c);
    }
    d.detach(c);
    let at = d.nodes[n].children.iter().position(|&x| x == old_i).unwrap_or(0);
    d.detach(old_i);
    d.insert(n, c, Some(at));
    ret_node(out, dp, old_i)
}

unsafe extern "C" fn remove_child(this: This, child: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    match node_of(child) {
        Some((cd, ci)) if cd == dp && d.nodes[ci].parent == n && d.kind(ci) != ATTRIBUTE => {
            d.detach(ci);
            if out.is_null() {
                return S_OK;
            }
            ret_node(out, dp, ci)
        }
        _ => err(E_INVALIDARG, "The parameter Node is not a child of this Node."),
    }
}

unsafe extern "C" fn append_child(this: This, new: usize, out: *mut usize) -> u32 {
    let (_, n, dp) = me(this);
    let c = match arg_node(new, dp) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let r = insert_child(unsafe { &mut *dp }, n, c, NONE);
    if r != S_OK {
        return r;
    }
    if out.is_null() {
        return S_OK;
    }
    ret_node(out, dp, c)
}

unsafe extern "C" fn has_child_nodes(this: This, out: *mut i16) -> u32 {
    let (d, n, _) = me(this);
    put_bool(out, !d.nodes[n].children.is_empty())
}

unsafe extern "C" fn get_owner_document(this: This, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    if d.kind(n) == DOCUMENT {
        return put_obj(out, 0);
    }
    ret_node(out, dp, 0)
}

unsafe extern "C" fn clone_node(this: This, deep: i32, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let deep = deep as i16 != 0;
    if d.kind(n) == DOCUMENT {
        // A new document.
        let nd = new_doc();
        let t = unsafe { &mut *nd };
        t.preserve_ws = d.preserve_ws;
        t.async_ = d.async_;
        t.validate = d.validate;
        t.resolve_ext = d.resolve_ext;
        t.sel_ns = d.sel_ns.clone();
        t.sel_ns_text = d.sel_ns_text.clone();
        t.sel_lang = d.sel_lang.clone();
        t.entities = d.entities.clone();
        t.dtd = d.dtd.clone();
        t.schemas = d.schemas;
        add_ref(t.schemas);
        if deep {
            for k in d.nodes[0].children.clone() {
                let c = t.copy_from(d, k, true);
                t.insert(0, c, None);
            }
        }
        return put_obj(out, node_obj(nd, 0));
    }
    let c = d.clone_node(n, deep);
    ret_node(out, dp, c)
}

pub fn type_string(k: u8) -> &'static str {
    match k {
        ELEMENT => "element",
        ATTRIBUTE => "attribute",
        TEXT => "text",
        CDATA => "cdatasection",
        ENTITY_REF => "entityreference",
        ENTITY => "entity",
        PI => "processinginstruction",
        COMMENT => "comment",
        DOCUMENT => "document",
        DOCTYPE => "documenttype",
        FRAGMENT => "documentfragment",
        _ => "notation",
    }
}

unsafe extern "C" fn get_type_string(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, type_string(d.kind(n)))
}

pub fn node_text(d: &Doc, n: usize) -> String {
    let t = d.text(n);
    if !d.preserve_ws && matches!(d.kind(n), ELEMENT | DOCUMENT | FRAGMENT | ENTITY_REF) {
        return t.trim_matches(is_space).into();
    }
    t
}

unsafe extern "C" fn get_text(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &node_text(d, n))
}

pub fn set_text(d: &mut Doc, n: usize, s: &str) -> u32 {
    match d.kind(n) {
        ELEMENT | FRAGMENT | ENTITY_REF => {
            for c in d.nodes[n].children.clone() {
                d.detach(c);
            }
            if !s.is_empty() {
                let t = d.add(TEXT, "", s);
                d.insert(n, t, None);
            }
            S_OK
        }
        DOCUMENT => wrong_type(DOCUMENT),
        _ => {
            d.nodes[n].value = s.into();
            S_OK
        }
    }
}

unsafe extern "C" fn put_text(this: This, s: usize) -> u32 {
    let (d, n, _) = me(this);
    set_text(d, n, &from_bstr(s))
}

unsafe extern "C" fn get_true(_this: This, out: *mut i16) -> u32 {
    put_bool(out, true)
}

/// An attribute its DTD or schema added is not `specified`.
unsafe extern "C" fn get_specified(this: This, out: *mut i16) -> u32 {
    let (d, n, _) = me(this);
    put_bool(out, !(d.kind(n) == ATTRIBUTE && d.defaulted.contains(&n)))
}

/// Its XDR declaration (ElementType, AttributeType).
unsafe extern "C" fn get_definition(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    match crate::dt::definition(d, n) {
        Some((sd, sn)) => put_obj(out, node_obj(sd, sn)),
        None => put_obj(out, 0),
    }
}

unsafe extern "C" fn get_typed_value(this: This, out: *mut Variant) -> u32 {
    let (d, n, _) = me(this);
    if let Some(t) = crate::dt::data_type(d, n) {
        let text = if d.kind(n) == ELEMENT { node_text(d, n) } else { d.text(n) };
        return match crate::dt::typed(&t, &text) {
            Ok(v) => put_var(out, v),
            Err(m) => err(E_FAIL, &m),
        };
    }
    match d.kind(n) {
        ELEMENT => put_var(out, Variant::str(&node_text(d, n))),
        k if has_value(k) => put_var(out, Variant::str(&d.nodes[n].value)),
        _ => put_var(out, Variant::null()),
    }
}

unsafe extern "C" fn put_typed_value(this: This, v: Variant) -> u32 {
    let (d, n, _) = me(this);
    let s = match crate::dt::data_type(d, n) {
        Some(t) => match crate::dt::text_of(&t, &v) {
            Ok(s) => s,
            Err(m) => return err(E_FAIL, &m),
        },
        None => match v.to_string() {
            Some(s) => s,
            None => return E_INVALIDARG,
        },
    };
    set_text(d, n, &s)
}

unsafe extern "C" fn get_data_type(this: This, out: *mut Variant) -> u32 {
    let (d, n, _) = me(this);
    match crate::dt::data_type(d, n) {
        Some(t) => put_var(out, Variant::str(&t)),
        None => put_var(out, Variant::null()),
    }
}

unsafe extern "C" fn put_data_type(this: This, s: usize) -> u32 {
    let (d, n, _) = me(this);
    match crate::dt::set_type(d, n, &from_bstr(s)) {
        Ok(()) => S_OK,
        Err(m) => err(E_FAIL, &m),
    }
}

unsafe extern "C" fn get_xml(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &crate::ser::xml(d, n, false))
}

fn run_xslt(this: This, style: usize) -> Result<crate::xslt::Output, u32> {
    let (d, n, _) = me(this);
    let Some((sd, si)) = node_of(style) else { return Err(err(E_INVALIDARG, "The stylesheet is not a node of this implementation.")) };
    // Modules (xsl:import, xsl:include): files, file: and http: URLs.
    let load = |url: &str| -> Option<String> {
        let lower = url.to_ascii_lowercase();
        let bytes = if lower.starts_with("http://") { crate::http::fetch(url) } else { crate::docm::read_file(url) }?;
        Some(crate::enc::decode(&bytes))
    };
    let sty = if core::ptr::eq(sd, d as *const Doc) { None } else { Some(unsafe { &*sd }) };
    crate::xslt::run(d, n, sty, si, &load).map_err(|e| {
        let mut c = e.chars();
        let msg: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
        err(E_FAIL, &msg)
    })
}

unsafe extern "C" fn transform_node(this: This, style: usize, out: *mut usize) -> u32 {
    match run_xslt(this, style) {
        Ok(o) => put_bstr(out, &o.string()),
        Err(e) => e,
    }
}

/// transformNodeToObject: into a document (loaded from the result) or a
/// stream (the result's bytes in xsl:output's encoding).
unsafe extern "C" fn transform_to_object(this: This, style: usize, outv: Variant) -> u32 {
    let o = match run_xslt(this, style) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let target = outv.unk();
    if let Some((td, ti)) = node_of(target) {
        if unsafe { (*td).kind(ti) } == DOCUMENT {
            let text = alloc::format!("{}{}", o.declaration(&o.encoding), o.body);
            return if crate::docm::load_text(td, &text, "") { S_OK } else { err(E_FAIL, "The result of the transformation is not well-formed XML.") };
        }
        return err(E_INVALIDARG, "The output must be a DOM document or a stream.");
    }
    if crate::docm::write_stream(target, &o.bytes()) { S_OK } else { err(E_INVALIDARG, "The output must be a DOM document or a stream.") }
}

pub fn bad_query(expr: &str) -> u32 {
    err(E_FAIL, &alloc::format!("Invalid query or unknown method.\r\n-->{expr}<--"))
}

unsafe extern "C" fn select_nodes(this: This, q: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let expr = from_bstr(q);
    match crate::xpath::select(d, n, &expr) {
        Ok(v) => put_obj(out, lists::new_static(dp, v)),
        Err(()) => bad_query(&expr),
    }
}

unsafe extern "C" fn select_single(this: This, q: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let expr = from_bstr(q);
    match crate::xpath::select(d, n, &expr) {
        Ok(v) => ret_node(out, dp, v.first().copied().unwrap_or(NONE)),
        Err(()) => bad_query(&expr),
    }
}

unsafe extern "C" fn get_ns_uri(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &d.nodes[n].ns)
}

unsafe extern "C" fn get_prefix(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    let p = String::from(d.prefix(n));
    put_bstr(out, &p)
}

unsafe extern "C" fn get_base_name(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &d.base_name(n))
}

// ---- IXMLDOMElement ----

unsafe extern "C" fn get_attribute(this: This, name: usize, out: *mut Variant) -> u32 {
    let (d, n, _) = me(this);
    let a = d.attr(n, &from_bstr(name));
    if a == NONE { put_var(out, Variant::null()) } else { put_var(out, Variant::str(&d.nodes[a].value)) }
}

unsafe extern "C" fn set_attribute(this: This, name: usize, v: Variant) -> u32 {
    let (d, n, _) = me(this);
    let name = from_bstr(name);
    if let Some(e) = crate::docm::name_err(&name) {
        return e;
    }
    let Some(s) = v.to_string() else { return E_INVALIDARG };
    d.set_attr(n, &name, &s);
    S_OK
}

unsafe extern "C" fn remove_attribute(this: This, name: usize) -> u32 {
    let (d, n, _) = me(this);
    let a = d.attr(n, &from_bstr(name));
    if a != NONE {
        d.detach(a);
    }
    S_OK
}

unsafe extern "C" fn get_attribute_node(this: This, name: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let a = d.attr(n, &from_bstr(name));
    ret_node(out, dp, a)
}

/// setAttributeNode and setNamedItem: the attribute it replaced, if any.
pub fn set_attr_node(dp: *mut Doc, e: usize, attr: usize) -> Result<usize, u32> {
    let Some((ad, ai)) = node_of(attr) else { return Err(E_INVALIDARG) };
    let a_doc = unsafe { &*ad };
    if a_doc.kind(ai) != ATTRIBUTE {
        return Err(E_INVALIDARG);
    }
    if a_doc.nodes[ai].parent != NONE {
        if ad == dp && a_doc.nodes[ai].parent == e {
            return Ok(NONE);
        }
        // In use by another element.
        return Err(err(E_FAIL, "The Attribute node cannot be inserted because it is already an attribute of another element."));
    }
    let a = arg_node(attr, dp)?;
    let d = unsafe { &mut *dp };
    let name = d.nodes[a].name.clone();
    let old = d.attr(e, &name);
    let at = old.and_pos(d, e);
    if old != NONE {
        d.detach(old);
    }
    d.nodes[a].parent = e;
    match at {
        Some(i) => d.nodes[e].attrs.insert(i, a),
        None => d.nodes[e].attrs.push(a),
    }
    Ok(old)
}

trait AttrPos {
    fn and_pos(self, d: &Doc, e: usize) -> Option<usize>;
}
impl AttrPos for usize {
    fn and_pos(self, d: &Doc, e: usize) -> Option<usize> {
        if self == NONE { None } else { d.nodes[e].attrs.iter().position(|&x| x == self) }
    }
}

unsafe extern "C" fn set_attribute_node(this: This, attr: usize, out: *mut usize) -> u32 {
    let (_, n, dp) = me(this);
    match set_attr_node(dp, n, attr) {
        Ok(old) => ret_node(out, dp, old),
        Err(e) => e,
    }
}

unsafe extern "C" fn remove_attribute_node(this: This, attr: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    match node_of(attr) {
        Some((ad, ai)) if ad == dp && d.kind(ai) == ATTRIBUTE && d.nodes[ai].parent == n => {
            d.detach(ai);
            ret_node(out, dp, ai)
        }
        _ => err(E_INVALIDARG, "The parameter Node is not a child of this Node."),
    }
}

unsafe extern "C" fn get_elements_by_tag(this: This, name: usize, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let v = d.elements_by_name(n, &from_bstr(name));
    put_obj(out, lists::new_static(dp, v))
}

fn normalize(d: &mut Doc, n: usize) {
    let kids = d.nodes[n].children.clone();
    let mut prev_text = NONE;
    for c in kids {
        match d.kind(c) {
            TEXT => {
                if d.nodes[c].value.is_empty() {
                    d.detach(c);
                } else if prev_text != NONE {
                    let v = core::mem::take(&mut d.nodes[c].value);
                    d.nodes[prev_text].value.push_str(&v);
                    d.detach(c);
                } else {
                    prev_text = c;
                }
            }
            ELEMENT => {
                normalize(d, c);
                prev_text = NONE;
            }
            _ => prev_text = NONE,
        }
    }
}

unsafe extern "C" fn normalize_m(this: This) -> u32 {
    let (d, n, _) = me(this);
    normalize(d, n);
    S_OK
}

// ---- IXMLDOMAttribute, IXMLDOMProcessingInstruction ----

unsafe extern "C" fn get_value_var(this: This, out: *mut Variant) -> u32 {
    let (d, n, _) = me(this);
    put_var(out, Variant::str(&d.nodes[n].value))
}

unsafe extern "C" fn get_value_bstr(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &d.nodes[n].value)
}

unsafe extern "C" fn put_value_bstr(this: This, s: usize) -> u32 {
    let (d, n, _) = me(this);
    d.nodes[n].value = from_bstr(s);
    S_OK
}

// ---- IXMLDOMCharacterData, IXMLDOMText ----

fn units(d: &Doc, n: usize) -> Vec<u16> {
    d.nodes[n].value.encode_utf16().collect()
}

unsafe extern "C" fn char_length(this: This, out: *mut i32) -> u32 {
    let (d, n, _) = me(this);
    put_i32(out, units(d, n).len() as i32)
}

unsafe extern "C" fn substring_data(this: This, off: i32, count: i32, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    let u = units(d, n);
    if let Some(e) = range_err(off, count, u.len()) {
        return e;
    }
    let end = (off as usize).saturating_add(count as usize).min(u.len());
    put_bstr(out, &from_wide(&u[off as usize..end]))
}

unsafe extern "C" fn append_data(this: This, s: usize) -> u32 {
    let (d, n, _) = me(this);
    let s = from_bstr(s);
    d.nodes[n].value.push_str(&s);
    S_OK
}

fn range_err(off: i32, count: i32, len: usize) -> Option<u32> {
    if off < 0 || off as usize > len {
        return Some(err(E_INVALIDARG, "The offset must be 0 or a positive number that is not greater than the number of characters in the data."));
    }
    if count < 0 {
        return Some(err(E_INVALIDARG, "The count must be 0 or a positive number."));
    }
    None
}

fn splice(d: &mut Doc, n: usize, off: i32, count: i32, with: &str) -> u32 {
    let mut u = units(d, n);
    if let Some(e) = range_err(off, count, u.len()) {
        return e;
    }
    let end = (off as usize).saturating_add(count as usize).min(u.len());
    let w: Vec<u16> = with.encode_utf16().collect();
    u.splice(off as usize..end, w);
    d.nodes[n].value = from_wide(&u);
    S_OK
}

unsafe extern "C" fn insert_data(this: This, off: i32, s: usize) -> u32 {
    let (d, n, _) = me(this);
    splice(d, n, off, 0, &from_bstr(s))
}

unsafe extern "C" fn delete_data(this: This, off: i32, count: i32) -> u32 {
    let (d, n, _) = me(this);
    splice(d, n, off, count, "")
}

unsafe extern "C" fn replace_data(this: This, off: i32, count: i32, s: usize) -> u32 {
    let (d, n, _) = me(this);
    splice(d, n, off, count, &from_bstr(s))
}

unsafe extern "C" fn split_text(this: This, off: i32, out: *mut usize) -> u32 {
    let (d, n, dp) = me(this);
    let u = units(d, n);
    if let Some(e) = range_err(off, 0, u.len()) {
        return e;
    }
    let tail = from_wide(&u[off as usize..]);
    d.nodes[n].value = from_wide(&u[..off as usize]);
    let kind = d.kind(n);
    let t = d.add(kind, "", &tail);
    let p = d.nodes[n].parent;
    if p != NONE {
        let i = d.index_in_parent(n).unwrap_or(0);
        d.insert(p, t, Some(i + 1));
    }
    ret_node(out, dp, t)
}

// ---- IXMLDOMDocumentType, entity, notation ----

unsafe extern "C" fn get_name(this: This, out: *mut usize) -> u32 {
    let (d, n, _) = me(this);
    put_bstr(out, &d.nodes[n].name)
}

unsafe extern "C" fn get_empty_map(this: This, out: *mut usize) -> u32 {
    let (_, _, dp) = me(this);
    put_obj(out, lists::new_static(dp, Vec::new()))
}

unsafe extern "C" fn get_null_var(_this: This, out: *mut Variant) -> u32 {
    put_var(out, Variant::null())
}

unsafe extern "C" fn get_empty_bstr(_this: This, out: *mut usize) -> u32 {
    put_bstr(out, "")
}

com_thunks! {
    __n_name => get_node_name, 8;
    __n_get_value => get_node_value, 8;
    __n_put_value => put_node_value, 20;
    __n_type => get_node_type, 8;
    __n_parent => get_parent, 8;
    __n_children => get_child_nodes, 8;
    __n_first => get_first_child, 8;
    __n_last => get_last_child, 8;
    __n_prev => get_previous, 8;
    __n_next => get_next, 8;
    __n_attrs => get_attributes, 8;
    __n_insert => insert_before, 28;
    __n_replace => replace_child, 16;
    __n_remove => remove_child, 12;
    __n_append => append_child, 12;
    __n_has_children => has_child_nodes, 8;
    __n_owner => get_owner_document, 8;
    __n_clone => clone_node, 12;
    __n_type_string => get_type_string, 8;
    __n_get_text => get_text, 8;
    __n_put_text => put_text, 8;
    __n_true => get_true, 8;
    __n_specified => get_specified, 8;
    __n_definition => get_definition, 8;
    __n_get_typed => get_typed_value, 8;
    __n_put_typed => put_typed_value, 20;
    __n_get_dtype => get_data_type, 8;
    __n_put_dtype => put_data_type, 8;
    __n_xml => get_xml, 8;
    __n_transform => transform_node, 12;
    __n_select => select_nodes, 12;
    __n_select1 => select_single, 12;
    __n_ns => get_ns_uri, 8;
    __n_prefix => get_prefix, 8;
    __n_base => get_base_name, 8;
    __n_transform_obj => transform_to_object, 24;
    __e_get_attr => get_attribute, 12;
    __e_set_attr => set_attribute, 24;
    __e_remove_attr => remove_attribute, 8;
    __e_get_attr_node => get_attribute_node, 12;
    __e_set_attr_node => set_attribute_node, 12;
    __e_remove_attr_node => remove_attribute_node, 12;
    __e_by_tag => get_elements_by_tag, 12;
    __e_normalize => normalize_m, 4;
    __a_get_value => get_value_var, 8;
    __v_get => get_value_bstr, 8;
    __v_put => put_value_bstr, 8;
    __c_length => char_length, 8;
    __c_substring => substring_data, 16;
    __c_append => append_data, 8;
    __c_insert => insert_data, 12;
    __c_delete => delete_data, 12;
    __c_replace => replace_data, 16;
    __t_split => split_text, 12;
    __d_name => get_name, 8;
    __d_empty_map => get_empty_map, 8;
    __d_null_var => get_null_var, 8;
    __d_empty_bstr => get_empty_bstr, 8;
}

/// IUnknown, IDispatch and IXMLDOMNode: slots 0 to 42.
pub const COMMON: [Fp; 43] = [
    __x_qi,
    __x_addref,
    __x_release,
    __x_disp_count,
    __x_disp_typeinfo,
    __x_disp_ids,
    __x_disp_invoke,
    __n_name,
    __n_get_value,
    __n_put_value,
    __n_type,
    __n_parent,
    __n_children,
    __n_first,
    __n_last,
    __n_prev,
    __n_next,
    __n_attrs,
    __n_insert,
    __n_replace,
    __n_remove,
    __n_append,
    __n_has_children,
    __n_owner,
    __n_clone,
    __n_type_string,
    __n_get_text,
    __n_put_text,
    __n_specified,
    __n_definition,
    __n_get_typed,
    __n_put_typed,
    __n_get_dtype,
    __n_put_dtype,
    __n_xml,
    __n_transform,
    __n_select,
    __n_select1,
    __n_true,
    __n_ns,
    __n_prefix,
    __n_base,
    __n_transform_obj,
];

pub const fn cat<const A: usize, const B: usize, const C: usize>(a: [Fp; A], b: [Fp; B]) -> [Fp; C] {
    let mut out = [a[0]; C];
    let mut i = 0;
    while i < A {
        out[i] = a[i];
        i += 1;
    }
    let mut j = 0;
    while j < B {
        out[A + j] = b[j];
        j += 1;
    }
    out
}

pub static NODE_VTBL: Vtbl<43> = Vtbl(COMMON);
pub static ELEM_VTBL: Vtbl<52> = Vtbl(cat(COMMON, [__d_name, __e_get_attr, __e_set_attr, __e_remove_attr, __e_get_attr_node, __e_set_attr_node, __e_remove_attr_node, __e_by_tag, __e_normalize]));
pub static ATTR_VTBL: Vtbl<46> = Vtbl(cat(COMMON, [__d_name, __a_get_value, __n_put_value]));
const CHAR: [Fp; 8] = [__v_get, __v_put, __c_length, __c_substring, __c_append, __c_insert, __c_delete, __c_replace];
pub static CHAR_VTBL: Vtbl<51> = Vtbl(cat(COMMON, CHAR));
pub static TEXT_VTBL: Vtbl<52> = Vtbl(cat::<51, 1, 52>(cat(COMMON, CHAR), [__t_split]));
pub static PI_VTBL: Vtbl<46> = Vtbl(cat(COMMON, [__d_name, __v_get, __v_put]));
pub static DOCTYPE_VTBL: Vtbl<46> = Vtbl(cat(COMMON, [__d_name, __d_empty_map, __d_empty_map]));
pub static NOTATION_VTBL: Vtbl<45> = Vtbl(cat(COMMON, [__d_null_var, __d_null_var]));
pub static ENTITY_VTBL: Vtbl<46> = Vtbl(cat(COMMON, [__d_null_var, __d_null_var, __d_empty_bstr]));

pub fn vtbl_for(kind: u8) -> *const Fp {
    match kind {
        ELEMENT => ELEM_VTBL.0.as_ptr(),
        ATTRIBUTE => ATTR_VTBL.0.as_ptr(),
        TEXT | CDATA => TEXT_VTBL.0.as_ptr(),
        COMMENT => CHAR_VTBL.0.as_ptr(),
        PI => PI_VTBL.0.as_ptr(),
        DOCTYPE => DOCTYPE_VTBL.0.as_ptr(),
        NOTATION => NOTATION_VTBL.0.as_ptr(),
        ENTITY => ENTITY_VTBL.0.as_ptr(),
        DOCUMENT => crate::docm::DOC_VTBL.0.as_ptr(),
        _ => NODE_VTBL.0.as_ptr(),
    }
}

pub fn is_node_vtbl(v: *const Fp) -> bool {
    [
        NODE_VTBL.0.as_ptr(),
        ELEM_VTBL.0.as_ptr(),
        ATTR_VTBL.0.as_ptr(),
        CHAR_VTBL.0.as_ptr(),
        TEXT_VTBL.0.as_ptr(),
        PI_VTBL.0.as_ptr(),
        DOCTYPE_VTBL.0.as_ptr(),
        NOTATION_VTBL.0.as_ptr(),
        ENTITY_VTBL.0.as_ptr(),
        crate::docm::DOC_VTBL.0.as_ptr(),
    ]
    .contains(&v)
}

/// The interfaces (beyond IXMLDOMNode) a node of a kind has.
pub fn kind_iids(kind: u8) -> &'static [Guid] {
    match kind {
        ELEMENT => &[IID_ELEMENT],
        ATTRIBUTE => &[IID_ATTRIBUTE],
        TEXT => &[IID_CHARDATA, IID_TEXT],
        CDATA => &[IID_CHARDATA, IID_TEXT, IID_CDATA],
        COMMENT => &[IID_CHARDATA, IID_COMMENT],
        PI => &[IID_PI],
        DOCUMENT => &[IID_DOCUMENT, IID_DOCUMENT2, IID_DOCUMENT3],
        DOCTYPE => &[IID_DOCTYPE],
        FRAGMENT => &[IID_FRAGMENT],
        ENTITY_REF => &[IID_ENTITYREF],
        ENTITY => &[IID_ENTITY],
        NOTATION => &[IID_NOTATION],
        _ => &[],
    }
}
