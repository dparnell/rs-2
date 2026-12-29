//! IXMLDOMNodeList (a node's children, live, or a set of nodes from
//! selectNodes and getElementsByTagName), IXMLDOMNamedNodeMap (an
//! element's attributes, live), IXMLDOMParseError, IXMLDOMImplementation
//! and IEnumVARIANT for _newEnum.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::dom::*;
use crate::node::{ret_node, set_attr_node};
use crate::com_thunks;

#[repr(C)]
pub struct ListObj {
    h: Hdr,
    doc: *mut Doc,
    /// Live: the children of this node; else `nodes`.
    live: usize,
    nodes: Vec<usize>,
    at: usize,
}

impl ListObj {
    fn items<'a>(&'a self, d: &'a Doc) -> &'a [usize] {
        if self.live != NONE { &d.nodes[self.live].children } else { &self.nodes }
    }
}

pub fn new_live(d: *mut Doc, n: usize) -> usize {
    doc_hold(d);
    Box::into_raw(Box::new(ListObj { h: Hdr { vtbl: LIST_VTBL.0.as_ptr(), refs: 1, tag: T_LIST }, doc: d, live: n, nodes: Vec::new(), at: 0 })) as usize
}

pub fn new_static(d: *mut Doc, nodes: Vec<usize>) -> usize {
    doc_hold(d);
    Box::into_raw(Box::new(ListObj { h: Hdr { vtbl: LIST_VTBL.0.as_ptr(), refs: 1, tag: T_LIST }, doc: d, live: NONE, nodes, at: 0 })) as usize
}

pub unsafe fn free_list(p: *mut ListObj) {
    let o = unsafe { Box::from_raw(p) };
    doc_release(o.doc);
}

fn list<'a>(this: *mut ListObj) -> (&'a mut ListObj, &'a mut Doc) {
    let o = unsafe { &mut *this };
    let d = unsafe { &mut *o.doc };
    (o, d)
}

unsafe extern "C" fn list_item(this: *mut ListObj, i: i32, out: *mut usize) -> u32 {
    let (o, d) = list(this);
    let n = if i < 0 { NONE } else { o.items(d).get(i as usize).copied().unwrap_or(NONE) };
    ret_node(out, o.doc, n)
}

unsafe extern "C" fn list_length(this: *mut ListObj, out: *mut i32) -> u32 {
    let (o, d) = list(this);
    put_i32(out, o.items(d).len() as i32)
}

unsafe extern "C" fn list_next(this: *mut ListObj, out: *mut usize) -> u32 {
    let (o, d) = list(this);
    let n = o.items(d).get(o.at).copied().unwrap_or(NONE);
    if n != NONE {
        o.at += 1;
    }
    ret_node(out, o.doc, n)
}

unsafe extern "C" fn list_peek(this: *mut ListObj, out: *mut usize) -> u32 {
    let (o, d) = list(this);
    let n = o.items(d).get(o.at).copied().unwrap_or(NONE);
    ret_node(out, o.doc, n)
}

unsafe extern "C" fn list_reset(this: *mut ListObj) -> u32 {
    list(this).0.at = 0;
    S_OK
}

unsafe extern "C" fn list_enum(this: *mut ListObj, out: *mut usize) -> u32 {
    let (o, d) = list(this);
    let v = o.items(d).to_vec();
    put_obj(out, new_enum(o.doc, v))
}

unsafe extern "C" fn list_remove_all(this: *mut ListObj) -> u32 {
    let (o, d) = list(this);
    for n in o.items(d).to_vec() {
        d.detach(n);
    }
    S_OK
}

unsafe extern "C" fn list_clone(this: *mut ListObj, out: *mut usize) -> u32 {
    let (o, d) = list(this);
    let v = o.items(d).to_vec();
    put_obj(out, new_static(o.doc, v))
}

// ---- Attributes ----

#[repr(C)]
pub struct MapObj {
    h: Hdr,
    doc: *mut Doc,
    elem: usize,
    at: usize,
}

pub fn new_map(d: *mut Doc, e: usize) -> usize {
    doc_hold(d);
    Box::into_raw(Box::new(MapObj { h: Hdr { vtbl: MAP_VTBL.0.as_ptr(), refs: 1, tag: T_MAP }, doc: d, elem: e, at: 0 })) as usize
}

pub unsafe fn free_map(p: *mut MapObj) {
    let o = unsafe { Box::from_raw(p) };
    doc_release(o.doc);
}

fn map<'a>(this: *mut MapObj) -> (&'a mut MapObj, &'a mut Doc) {
    let o = unsafe { &mut *this };
    let d = unsafe { &mut *o.doc };
    (o, d)
}

unsafe extern "C" fn map_get(this: *mut MapObj, name: usize, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    ret_node(out, o.doc, d.attr(o.elem, &from_bstr(name)))
}

unsafe extern "C" fn map_set(this: *mut MapObj, attr: usize, out: *mut usize) -> u32 {
    let (o, _) = map(this);
    match set_attr_node(o.doc, o.elem, attr) {
        Ok(old) => ret_node(out, o.doc, old),
        Err(e) => e,
    }
}

unsafe extern "C" fn map_remove(this: *mut MapObj, name: usize, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    let a = d.attr(o.elem, &from_bstr(name));
    if a != NONE {
        d.detach(a);
    }
    ret_node(out, o.doc, a)
}

unsafe extern "C" fn map_item(this: *mut MapObj, i: i32, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    let n = if i < 0 { NONE } else { d.nodes[o.elem].attrs.get(i as usize).copied().unwrap_or(NONE) };
    ret_node(out, o.doc, n)
}

unsafe extern "C" fn map_length(this: *mut MapObj, out: *mut i32) -> u32 {
    let (o, d) = map(this);
    put_i32(out, d.nodes[o.elem].attrs.len() as i32)
}

unsafe extern "C" fn map_get_q(this: *mut MapObj, base: usize, ns: usize, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    ret_node(out, o.doc, d.attr_ns(o.elem, &from_bstr(base), &from_bstr(ns)))
}

unsafe extern "C" fn map_remove_q(this: *mut MapObj, base: usize, ns: usize, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    let a = d.attr_ns(o.elem, &from_bstr(base), &from_bstr(ns));
    if a != NONE {
        d.detach(a);
    }
    ret_node(out, o.doc, a)
}

unsafe extern "C" fn map_next(this: *mut MapObj, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    let n = d.nodes[o.elem].attrs.get(o.at).copied().unwrap_or(NONE);
    if n != NONE {
        o.at += 1;
    }
    ret_node(out, o.doc, n)
}

unsafe extern "C" fn map_reset(this: *mut MapObj) -> u32 {
    map(this).0.at = 0;
    S_OK
}

unsafe extern "C" fn map_enum(this: *mut MapObj, out: *mut usize) -> u32 {
    let (o, d) = map(this);
    let v = d.nodes[o.elem].attrs.clone();
    put_obj(out, new_enum(o.doc, v))
}

// ---- IXMLDOMParseError ----

#[repr(C)]
pub struct ErrObj {
    h: Hdr,
    e: ParseErr,
}

pub fn new_err(e: &ParseErr) -> usize {
    Box::into_raw(Box::new(ErrObj { h: Hdr { vtbl: ERR_VTBL.0.as_ptr(), refs: 1, tag: T_ERR }, e: e.clone() })) as usize
}

fn err<'a>(this: *mut ErrObj) -> &'a ParseErr {
    unsafe { &(*this).e }
}

unsafe extern "C" fn err_code(this: *mut ErrObj, out: *mut i32) -> u32 {
    put_i32(out, err(this).code as i32)
}
unsafe extern "C" fn err_url(this: *mut ErrObj, out: *mut usize) -> u32 {
    put_bstr(out, &err(this).url)
}
unsafe extern "C" fn err_reason(this: *mut ErrObj, out: *mut usize) -> u32 {
    put_bstr(out, &err(this).reason)
}
unsafe extern "C" fn err_src(this: *mut ErrObj, out: *mut usize) -> u32 {
    put_bstr(out, &err(this).src)
}
unsafe extern "C" fn err_line(this: *mut ErrObj, out: *mut i32) -> u32 {
    put_i32(out, err(this).line)
}
unsafe extern "C" fn err_linepos(this: *mut ErrObj, out: *mut i32) -> u32 {
    put_i32(out, err(this).linepos)
}
unsafe extern "C" fn err_filepos(this: *mut ErrObj, out: *mut i32) -> u32 {
    put_i32(out, err(this).filepos)
}

// ---- IXMLDOMImplementation ----

pub fn new_impl() -> usize {
    Box::into_raw(Box::new(Hdr { vtbl: IMPL_VTBL.0.as_ptr(), refs: 1, tag: T_IMPL })) as usize
}

unsafe extern "C" fn has_feature(_this: usize, feature: usize, version: usize, out: *mut i16) -> u32 {
    let f = from_bstr(feature).to_ascii_uppercase();
    let v = from_bstr(version);
    put_bool(out, (f == "XML" || f == "DOM" || f == "MS-DOM") && (v.is_empty() || v == "1.0"))
}

// ---- IEnumVARIANT ----

#[repr(C)]
pub struct EnumObj {
    h: Hdr,
    doc: *mut Doc,
    nodes: Vec<usize>,
    at: usize,
    /// Strings instead of nodes (a schema collection's namespaces).
    strs: Vec<String>,
}

fn new_enum(d: *mut Doc, nodes: Vec<usize>) -> usize {
    doc_hold(d);
    Box::into_raw(Box::new(EnumObj { h: Hdr { vtbl: ENUM_VTBL.0.as_ptr(), refs: 1, tag: T_ENUM }, doc: d, nodes, at: 0, strs: Vec::new() })) as usize
}

/// An IEnumVARIANT of BSTRs.
pub fn new_str_enum(strs: Vec<String>) -> usize {
    Box::into_raw(Box::new(EnumObj { h: Hdr { vtbl: ENUM_VTBL.0.as_ptr(), refs: 1, tag: T_ENUM }, doc: core::ptr::null_mut(), nodes: Vec::new(), at: 0, strs })) as usize
}

pub unsafe fn free_enum(p: *mut Hdr) {
    let o = unsafe { Box::from_raw(p as *mut EnumObj) };
    if !o.doc.is_null() {
        doc_release(o.doc);
    }
}

unsafe extern "C" fn enum_next(this: *mut EnumObj, n: u32, out: *mut Variant, fetched: *mut u32) -> u32 {
    let o = unsafe { &mut *this };
    let mut k = 0;
    let len = if o.doc.is_null() { o.strs.len() } else { o.nodes.len() };
    while k < n && o.at < len {
        let v = if o.doc.is_null() { Variant::str(&o.strs[o.at]) } else { Variant { vt: VT_DISPATCH, lo: node_obj(o.doc, o.nodes[o.at]), ..Default::default() } };
        unsafe { *out.add(k as usize) = v };
        o.at += 1;
        k += 1;
    }
    if !fetched.is_null() {
        unsafe { *fetched = k };
    }
    if k == n { S_OK } else { S_FALSE }
}

unsafe extern "C" fn enum_skip(this: *mut EnumObj, n: u32) -> u32 {
    let o = unsafe { &mut *this };
    let len = if o.doc.is_null() { o.strs.len() } else { o.nodes.len() };
    o.at = (o.at + n as usize).min(len);
    if o.at < len { S_OK } else { S_FALSE }
}

unsafe extern "C" fn enum_reset(this: *mut EnumObj) -> u32 {
    unsafe { (*this).at = 0 };
    S_OK
}

unsafe extern "C" fn enum_clone(this: *mut EnumObj, out: *mut usize) -> u32 {
    let o = unsafe { &*this };
    let c = if o.doc.is_null() { new_str_enum(o.strs.clone()) } else { new_enum(o.doc, o.nodes.clone()) };
    unsafe { (*(c as *mut EnumObj)).at = o.at };
    put_obj(out, c)
}

com_thunks! {
    __l_item => list_item, 12;
    __l_length => list_length, 8;
    __l_next => list_next, 8;
    __l_reset => list_reset, 4;
    __l_enum => list_enum, 8;
    __l_peek => list_peek, 8;
    __l_remove_all => list_remove_all, 4;
    __l_clone => list_clone, 8;
    __m_get => map_get, 12;
    __m_set => map_set, 12;
    __m_remove => map_remove, 12;
    __m_item => map_item, 12;
    __m_length => map_length, 8;
    __m_get_q => map_get_q, 16;
    __m_remove_q => map_remove_q, 16;
    __m_next => map_next, 8;
    __m_reset => map_reset, 4;
    __m_enum => map_enum, 8;
    __r_code => err_code, 8;
    __r_url => err_url, 8;
    __r_reason => err_reason, 8;
    __r_src => err_src, 8;
    __r_line => err_line, 8;
    __r_linepos => err_linepos, 8;
    __r_filepos => err_filepos, 8;
    __i_has_feature => has_feature, 16;
    __en_next => enum_next, 16;
    __en_skip => enum_skip, 8;
    __en_reset => enum_reset, 4;
    __en_clone => enum_clone, 8;
}

const DISP: [Fp; 7] = [__x_qi, __x_addref, __x_release, __x_disp_count, __x_disp_typeinfo, __x_disp_ids, __x_disp_invoke];

/// IXMLDOMNodeList, then IXMLDOMSelection's own (expr, context, peekNode,
/// matches, removeNext, removeAll, clone, getProperty, setProperty).
pub static LIST_VTBL: Vtbl<23> = Vtbl(crate::node::cat(
    DISP,
    [__l_item, __l_length, __l_next, __l_reset, __l_enum, __x_ni8, __x_ni8, __x_ni8, __x_ni8, __l_peek, __x_ni12, __x_ni8, __l_remove_all, __l_clone, __x_ni12, __x_ni24],
));
pub static MAP_VTBL: Vtbl<17> = Vtbl(crate::node::cat(DISP, [__m_get, __m_set, __m_remove, __m_item, __m_length, __m_get_q, __m_remove_q, __m_next, __m_reset, __m_enum]));
pub static ERR_VTBL: Vtbl<14> = Vtbl(crate::node::cat(DISP, [__r_code, __r_url, __r_reason, __r_src, __r_line, __r_linepos, __r_filepos]));
pub static IMPL_VTBL: Vtbl<8> = Vtbl(crate::node::cat(DISP, [__i_has_feature]));
pub static ENUM_VTBL: Vtbl<7> = Vtbl([__x_qi, __x_addref, __x_release, __en_next, __en_skip, __en_reset, __en_clone]);
