//! W32XML.DLL: MSXML (msxml.dll, msxml2.dll, msxml3.dll) of rs2's Win32
//! layer (docs/WIN32.md, "MSXML"), rs2's own: an in-process COM server
//! for the DOM and XMLHTTP, as Windows always has registered.
//!
//! - dom.rs: the document, its nodes in an arena;
//! - parse.rs, ser.rs, enc.rs: reading and writing XML text and bytes;
//! - xpath.rs: selectNodes and selectSingleNode;
//! - xslt.rs: transformNode;
//! - schema.rs, dt.rs, scoll.rs: validation (DTDs, XDR schemas, their
//!   datatypes) and XMLSchemaCache;
//! - com.rs: the objects' plumbing (IUnknown, BSTRs, VARIANTs, thunks);
//! - node.rs, docm.rs, lists.rs: the DOM's interfaces;
//! - sax.rs: SAXXMLReader;
//! - disp.rs: IDispatch (late binding: OleVariant, scripts);
//! - http.rs: XMLHTTP over W32SOCK.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

pub mod com;
mod disp;
mod disptab;
mod docm;
mod dom;
mod dt;
mod enc;
mod http;
mod lists;
mod node;
mod parse;
mod sax;
mod schema;
mod scoll;
mod ser;
#[cfg(target_arch = "x86")]
mod thunks;
mod xpath;
mod xslt;

use alloc::vec::Vec;

use com::*;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// xslt.rs's log (xsl:message, what it cannot do).
pub fn xslt_log(s: &str) {
    com::log(s);
}

// ---- The classes ----

pub const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
pub const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;

const MS3: [u8; 8] = [0x89, 0xB9, 0x00, 0x00, 0xF8, 0x1F, 0xE2, 0x21];
const fn v3(d1: u32) -> Guid {
    guid(d1, 0xC551, 0x11D3, MS3)
}
const fn http_g(d1: u32) -> Guid {
    guid(d1, 0x4349, 0x11D2, [0x91, 0xA4, 0x00, 0xC0, 0x4F, 0x79, 0x69, 0xE8])
}

const fn v6(n: u32) -> Guid {
    guid(0x88D9_6A00 | n, 0xF192, 0x11D4, [0xA6, 0x5F, 0x00, 0x40, 0x96, 0x32, 0x51, 0xE5])
}

const DOC: u8 = 0;
const HTTP: u8 = 1;
const CACHE: u8 = 2;
const SAX: u8 = 3;

/// (CLSID, its name, ProgID, version-independent ProgID, what it makes).
pub const CLASSES: [(Guid, &str, &str, &str, u8); 19] = [
    (dom_iid(0x2933_BF90), "XML DOM Document", "Microsoft.XMLDOM", "Microsoft.XMLDOM", DOC),
    (dom_iid(0x2933_BF91), "Free Threaded XML DOM Document", "Microsoft.FreeThreadedXMLDOM", "Microsoft.FreeThreadedXMLDOM", DOC),
    (v3(0xF507_8F1B), "XML DOM Document 2.6", "Msxml2.DOMDocument.2.6", "Msxml2.DOMDocument", DOC),
    (v3(0xF507_8F1C), "Free Threaded XML DOM Document 2.6", "Msxml2.FreeThreadedDOMDocument.2.6", "Msxml2.FreeThreadedDOMDocument", DOC),
    (v3(0xF507_8F32), "XML DOM Document 3.0", "Msxml2.DOMDocument.3.0", "Msxml2.DOMDocument", DOC),
    (v3(0xF507_8F33), "Free Threaded XML DOM Document 3.0", "Msxml2.FreeThreadedDOMDocument.3.0", "Msxml2.FreeThreadedDOMDocument", DOC),
    (http_g(0xED8C_108E), "XML HTTP Request", "Microsoft.XMLHTTP", "Microsoft.XMLHTTP", HTTP),
    (v3(0xF507_8F1E), "XML HTTP 2.6", "Msxml2.XMLHTTP.2.6", "Msxml2.XMLHTTP", HTTP),
    (v3(0xF507_8F35), "XML HTTP 3.0", "Msxml2.XMLHTTP.3.0", "Msxml2.XMLHTTP", HTTP),
    (v3(0xF507_8F1D), "XML Schema Cache 2.6", "Msxml2.XMLSchemaCache.2.6", "Msxml2.XMLSchemaCache", CACHE),
    (v3(0xF507_8F34), "XML Schema Cache 3.0", "Msxml2.XMLSchemaCache.3.0", "Msxml2.XMLSchemaCache", CACHE),
    // MSXML6.DLL's (Windows XP SP3 has it): the same DOM. They have no
    // version-independent ProgID.
    (v6(0x05), "XML DOM Document 6.0", "Msxml2.DOMDocument.6.0", "Msxml2.DOMDocument.6.0", DOC),
    (v6(0x06), "Free Threaded XML DOM Document 6.0", "Msxml2.FreeThreadedDOMDocument.6.0", "Msxml2.FreeThreadedDOMDocument.6.0", DOC),
    (v6(0x0A), "XML HTTP 6.0", "Msxml2.XMLHTTP.6.0", "Msxml2.XMLHTTP.6.0", HTTP),
    (v6(0x07), "XML Schema Cache 6.0", "Msxml2.XMLSchemaCache.6.0", "Msxml2.XMLSchemaCache.6.0", CACHE),
    (v6(0x0C), "SAX XML Reader 6.0", "Msxml2.SAXXMLReader.6.0", "Msxml2.SAXXMLReader.6.0", SAX),
    (SAX_CLSID, "SAX XML Reader", "Msxml2.SAXXMLReader", "Msxml2.SAXXMLReader", SAX),
    (guid(0x3124_C396, 0xFB13, 0x4836, [0xA6, 0xAD, 0x13, 0x17, 0xF1, 0x71, 0x36, 0x88]), "SAX XML Reader 3.0", "Msxml2.SAXXMLReader.3.0", "Msxml2.SAXXMLReader", SAX),
    (guid(0x7C6E_29BC, 0x8B8B, 0x4C3D, [0x85, 0x9E, 0xAF, 0x6C, 0xD1, 0x58, 0xBE, 0x0F]), "SAX XML Reader 4.0", "Msxml2.SAXXMLReader.4.0", "Msxml2.SAXXMLReader", SAX),
];

/// CLSID_SAXXMLReader (msxml2.h's, unversioned).
const SAX_CLSID: Guid = guid(0x079A_A557, 0x4A18, 0x424A, [0x8E, 0xEE, 0xE3, 0x9F, 0x0A, 0x8D, 0x41, 0xB9]);

/// CLSID_XMLSchemaCache (msxml2.h's, unversioned): made, not registered.
const CACHE_CLSID: Guid = guid(0x3739_84C9, 0xB845, 0x449B, [0x91, 0xE7, 0x45, 0xAC, 0x83, 0x03, 0x6A, 0xDE]);

#[repr(C)]
struct Factory {
    h: Hdr,
    what: u8,
}
unsafe impl Sync for Factory {}

static DOC_FACTORY: Factory = Factory { h: Hdr { vtbl: FACTORY_VTBL.0.as_ptr(), refs: 1, tag: T_FACTORY }, what: DOC };
static HTTP_FACTORY: Factory = Factory { h: Hdr { vtbl: FACTORY_VTBL.0.as_ptr(), refs: 1, tag: T_FACTORY }, what: HTTP };
static CACHE_FACTORY: Factory = Factory { h: Hdr { vtbl: FACTORY_VTBL.0.as_ptr(), refs: 1, tag: T_FACTORY }, what: CACHE };
static SAX_FACTORY: Factory = Factory { h: Hdr { vtbl: FACTORY_VTBL.0.as_ptr(), refs: 1, tag: T_FACTORY }, what: SAX };

/// A new DOMDocument (referenced once).
pub fn new_document() -> usize {
    node_obj(new_doc(), 0)
}

unsafe extern "C" fn create_instance(this: *const Factory, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let o = match unsafe { (*this).what } {
        HTTP => http::new(),
        CACHE => scoll::new(Vec::new()),
        SAX => sax::new(),
        _ => new_document(),
    };
    let r = unsafe { unk_qi(o as *mut Hdr, iid, out) };
    release(o);
    r
}

unsafe extern "C" fn lock_server(_this: usize, _lock: i32) -> u32 {
    S_OK
}

com_thunks! {
    __f_create => create_instance, 16;
    __f_lock => lock_server, 8;
}

static FACTORY_VTBL: Vtbl<5> = Vtbl([__x_qi, __x_addref, __x_release, __f_create, __f_lock]);

/// DllGetClassObject: the class factory of a DOM document or XMLHTTP
/// class.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if clsid.is_null() {
        return E_INVALIDARG;
    }
    let c = unsafe { *clsid };
    let what = match CLASSES.iter().find(|e| e.0 == c) {
        Some(e) => e.4,
        None if c == CACHE_CLSID => CACHE,
        None => return CLASS_E_CLASSNOTAVAILABLE,
    };
    let f = match what {
        HTTP => &HTTP_FACTORY,
        CACHE => &CACHE_FACTORY,
        SAX => &SAX_FACTORY,
        _ => &DOC_FACTORY,
    };
    unsafe { unk_qi(f as *const Factory as *mut Hdr, iid, out) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

// ---- Registration (regsvr32): Windows has these keys from the start,
// and rs2's registry makes them too (userland/registry). ----

unsafe extern "stdcall" {
    #[link_name = "W32ADV.RegCreateKeyExW"]
    fn RegCreateKeyExW(key: u32, sub: *const u16, r: u32, class: usize, opt: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "W32ADV.RegSetValueExW"]
    fn RegSetValueExW(key: u32, name: *const u16, r: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

const HKCR: u32 = 0x8000_0000;

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn set_key(path: &str, name: &str, value: &str) -> bool {
    let mut k = 0;
    let mut disp = 0;
    if unsafe { RegCreateKeyExW(HKCR, wz(path).as_ptr(), 0, 0, 0, 0xF003F, 0, &mut k, &mut disp) } != 0 {
        return false;
    }
    let v = wz(value);
    let r = unsafe { RegSetValueExW(k as u32, wz(name).as_ptr(), 0, 1, v.as_ptr() as *const u8, (v.len() * 2) as u32) };
    unsafe { RegCloseKey(k as u32) };
    r == 0
}

pub fn guid_str(g: &Guid) -> alloc::string::String {
    let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let d2 = u16::from_le_bytes([g[4], g[5]]);
    let d3 = u16::from_le_bytes([g[6], g[7]]);
    alloc::format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}", g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllRegisterServer() -> u32 {
    let mut ok = true;
    for (g, name, progid, indep, _) in CLASSES {
        let c = alloc::format!("CLSID\\{}", guid_str(&g));
        ok &= set_key(&c, "", name);
        ok &= set_key(&alloc::format!("{c}\\InprocServer32"), "", if progid.ends_with("6.0") { "msxml6.dll" } else { "msxml3.dll" });
        ok &= set_key(&alloc::format!("{c}\\InprocServer32"), "ThreadingModel", "Both");
        ok &= set_key(&alloc::format!("{c}\\ProgID"), "", progid);
        ok &= set_key(&alloc::format!("{c}\\VersionIndependentProgID"), "", indep);
        for p in [progid, indep] {
            ok &= set_key(p, "", name);
            ok &= set_key(&alloc::format!("{p}\\CLSID"), "", &guid_str(&g));
        }
    }
    if ok { S_OK } else { E_FAIL }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllUnregisterServer() -> u32 {
    S_OK
}

/// f64's `%` calls it; x64 Windows targets take it from the C library,
/// which these DLLs do without.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
extern "C" fn fmod(a: f64, b: f64) -> f64 {
    libm::fmod(a, b)
}
