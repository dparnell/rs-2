//! IXMLDOMSchemaCollection: XMLSchemaCache (XDR schemas by namespace, for
//! a document's `schemas`) and a document's `namespaces`.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::com_thunks;
use crate::schema::{self, Schema};

#[repr(C)]
pub struct SColl {
    h: Hdr,
    pub items: Vec<(String, Rc<Schema>)>,
}

pub fn new(items: Vec<(String, Rc<Schema>)>) -> usize {
    Box::into_raw(Box::new(SColl { h: Hdr { vtbl: SCOLL_VTBL.0.as_ptr(), refs: 1, tag: T_SCOLL }, items })) as usize
}

pub unsafe fn free(p: *mut Hdr) {
    drop(unsafe { Box::from_raw(p as *mut SColl) });
}

fn of<'a>(p: usize) -> Option<&'a mut SColl> {
    if p == 0 || unsafe { (*(p as *const Hdr)).vtbl } != SCOLL_VTBL.0.as_ptr() {
        return None;
    }
    Some(unsafe { &mut *(p as *mut SColl) })
}

/// A collection's schemas (none when `p` is not one).
pub fn items(p: usize) -> Vec<(String, Rc<Schema>)> {
    of(p).map(|c| c.items.clone()).unwrap_or_default()
}

/// Is `p` a schema collection of ours?
pub fn is(p: usize) -> bool {
    of(p).is_some()
}

fn put(c: &mut SColl, ns: String, s: Rc<Schema>) {
    match c.items.iter_mut().find(|(n, _)| *n == ns) {
        Some(x) => x.1 = s,
        None => c.items.push((ns, s)),
    }
}

unsafe extern "C" fn add(this: *mut SColl, ns: usize, v: Variant) -> u32 {
    let c = unsafe { &mut *this };
    let ns = from_bstr(ns);
    if v.is_null_or_empty() {
        c.items.retain(|(n, _)| *n != ns);
        return S_OK;
    }
    let src = v.deref();
    // The schema document: loaded from a URL, or one given.
    let dp = if src.vt == VT_BSTR {
        let url = from_bstr(src.lo);
        let nd = new_doc();
        doc_hold(nd);
        unsafe { (*nd).validate = false };
        if !crate::docm::load_var(nd, &src) {
            let why = unsafe { String::from((*nd).err.reason.trim_end()) };
            doc_release(nd);
            return err(E_FAIL, &alloc::format!("Error while parsing \"{url}\". {why}"));
        }
        nd
    } else {
        match node_of(v.unk()) {
            Some((d, 0)) => {
                doc_hold(d);
                d
            }
            _ => return err(E_INVALIDARG, "The schema must be a URL or a DOM document."),
        }
    };
    let root = unsafe { (*dp).document_element() };
    let r = schema::xdr(dp, root, &ns, true);
    doc_release(dp);
    match r {
        Ok(s) => {
            put(c, ns, Rc::new(s));
            S_OK
        }
        Err((code, why)) => err(if code & 0x8000_0000 != 0 { code } else { E_FAIL }, &why),
    }
}

unsafe extern "C" fn get(this: *mut SColl, ns: usize, out: *mut usize) -> u32 {
    let ns = from_bstr(ns);
    match unsafe { &*this }.items.iter().find(|(n, _)| *n == ns) {
        Some((_, s)) if !s.doc.is_null() => put_obj(out, node_obj(s.doc, 0)),
        _ => put_obj(out, 0),
    }
}

unsafe extern "C" fn remove(this: *mut SColl, ns: usize) -> u32 {
    let ns = from_bstr(ns);
    unsafe { &mut *this }.items.retain(|(n, _)| *n != ns);
    S_OK
}

unsafe extern "C" fn length(this: *mut SColl, out: *mut i32) -> u32 {
    put_i32(out, unsafe { &*this }.items.len() as i32)
}

unsafe extern "C" fn ns_uri(this: *mut SColl, i: i32, out: *mut usize) -> u32 {
    match unsafe { &*this }.items.get(i as usize) {
        Some((n, _)) if i >= 0 => put_bstr(out, n),
        _ => err(E_FAIL, "The index is out of range."),
    }
}

unsafe extern "C" fn add_collection(this: *mut SColl, other: usize) -> u32 {
    let Some(o) = of(other) else { return err(E_INVALIDARG, "The parameter is not a schema collection.") };
    let more = o.items.clone();
    let c = unsafe { &mut *this };
    for (ns, s) in more {
        put(c, ns, s);
    }
    S_OK
}

unsafe extern "C" fn new_enum(this: *mut SColl, out: *mut usize) -> u32 {
    let v = unsafe { &*this }.items.iter().map(|(n, _)| n.clone()).collect();
    put_obj(out, crate::lists::new_str_enum(v))
}

com_thunks! {
    __s_add => add, 24;
    __s_get => get, 12;
    __s_remove => remove, 8;
    __s_length => length, 8;
    __s_ns => ns_uri, 12;
    __s_add_coll => add_collection, 8;
    __s_enum => new_enum, 8;
}

pub static SCOLL_VTBL: Vtbl<14> = Vtbl([
    __x_qi,
    __x_addref,
    __x_release,
    __x_disp_count,
    __x_disp_typeinfo,
    __x_disp_ids,
    __x_disp_invoke,
    __s_add,
    __s_get,
    __s_remove,
    __s_length,
    __s_ns,
    __s_add_coll,
    __s_enum,
]);

/// The interface's IID.
pub const IID_SCHEMACOLL: Guid = guid(0x3739_84C8, 0xB845, 0x449B, [0x91, 0xE7, 0x45, 0xAC, 0x83, 0x03, 0x6A, 0xDE]);
