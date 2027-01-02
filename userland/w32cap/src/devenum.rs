//! The list of the cameras: ICreateDevEnum, and a camera's moniker, which
//! has its name (IPropertyBag) and makes its filter.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::capture::{self, Device};
use crate::com::*;
use crate::enums;
use crate::sys::*;

const IID_CREATEDEVENUM: Guid = guid(0x2984_0822, 0x5b84, 0x11d0, [0xbd, 0x3b, 0, 0xa0, 0xc9, 0x11, 0xce, 0x86]);
const VIDEO_INPUT: Guid = guid(0x860b_b310, 0x5d01, 0x11d0, [0xbd, 0x3b, 0, 0xa0, 0xc9, 0x11, 0xce, 0x86]);
const IID_PROPERTYBAG: Guid = guid(0x5527_2a00, 0x42cb, 0x11ce, [0x81, 0x35, 0, 0xaa, 0, 0x4b, 0xb8, 0x51]);
const IID_MONIKER: Guid = ole(0xf);
const IID_PERSISTSTREAM: Guid = ole(0x109);
const IID_PARSEDISPLAYNAME: Guid = ole(0x11a);

const MK_E_SYNTAX: u32 = 0x8004_01e4;
const MK_E_NOOBJECT: u32 = 0x8004_01e5;
const MK_E_NOINVERSE: u32 = 0x8004_01ec;
/// HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND).
const NO_PROPERTY: u32 = 0x8007_0002;
const PREFIX: &str = "@device:pnp:";

const fn ole(n: u32) -> Guid {
    guid(n, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

pub fn new() -> Ref {
    make("device enumerator", ENUMERATOR, ()).take()
}

unsafe extern "C" fn create_class(_p: usize, class: usize, o: *mut usize, _flags: u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    // (S_FALSE, and no enumerator: a category with nothing in it.)
    let c = guid_at(class);
    if c != VIDEO_INPUT {
        crate::log!("no devices of category {}", crate::guid_text(&c));
        return S_FALSE;
    }
    let all = capture::devices();
    crate::log!("{} cameras", all.len());
    if all.is_empty() {
        return S_FALSE;
    }
    out(o, Ok(enums::monikers(all.into_iter().map(moniker).collect())))
}

/// A camera's moniker from its display name.
unsafe extern "C" fn parse(_p: usize, _bc: usize, name: *const u16, eaten: *mut u32, o: *mut usize) -> u32 {
    let w = wide_at(name);
    put(eaten, 0);
    let s = String::from_utf16_lossy(&w);
    let Some(path) = s.strip_prefix(PREFIX) else { return out(o, Err(MK_E_SYNTAX)) };
    let found = capture::devices().into_iter().find(|d| d.path.eq_ignore_ascii_case(path));
    if found.is_some() {
        put(eaten, w.len() as u32);
    }
    out(o, found.map(moniker).ok_or(MK_E_NOOBJECT))
}

// ---- A camera's moniker ----

fn moniker(d: Device) -> Ref {
    make("camera's moniker", MONIKER, d).take()
}

unsafe extern "C" fn class_id(_p: usize, o: *mut Guid) -> u32 {
    put(o, crate::classes::DEVICE_MONIKER);
    S_OK
}

unsafe extern "C" fn bind_object(p: usize, _bc: usize, _left: usize, iid: usize, o: *mut usize) -> u32 {
    let d = &this::<Device>(p).v;
    if o.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    // (Its number can be another's by now: the path is what counts.)
    let Some(d) = capture::devices().into_iter().find(|n| n.path == d.path) else { return MK_E_NOOBJECT };
    match capture::open(d.camera) {
        Some(f) => call(f.get(), 0, &[iid, o as usize]),
        None => MK_E_NOOBJECT,
    }
}

unsafe extern "C" fn bind_storage(p: usize, _bc: usize, _left: usize, iid: usize, o: *mut usize) -> u32 {
    call(p, 0, &[iid, o as usize])
}

unsafe extern "C" fn itself(p: usize, _bc: usize, _how: u32, _left: usize, o: *mut usize) -> u32 {
    out(o, Ref::of(p).ok_or(E_FAIL))
}

fn display_name(p: usize) -> Vec<u16> {
    format!("{PREFIX}{}", this::<Device>(p).path).encode_utf16().collect()
}

unsafe extern "C" fn name(p: usize, _bc: usize, _left: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, task_text(&display_name(p)));
    S_OK
}

unsafe extern "C" fn is_equal(p: usize, other: usize) -> u32 {
    match ours::<Device>(other, MONIKER[0].vtbl) {
        Some(o) if o.path == this::<Device>(p).path => S_OK,
        _ => S_FALSE,
    }
}

unsafe extern "C" fn hash(p: usize, o: *mut u32) -> u32 {
    put(o, this::<Device>(p).path.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32));
    S_OK
}

unsafe extern "C" fn no_system(_p: usize, o: *mut u32) -> u32 {
    put(o, 0);
    S_FALSE
}

unsafe extern "C" fn no_inverse(_p: usize, o: *mut usize) -> u32 {
    put(o, 0);
    MK_E_NOINVERSE
}

unsafe extern "C" fn no_parts(_p: usize, _forward: i32, o: *mut usize) -> u32 {
    put(o, 0);
    S_OK
}

unsafe extern "C" fn is_running(_p: usize, _bc: usize, _left: usize, _new: usize) -> u32 {
    S_FALSE
}

unsafe extern "C" fn not_dirty(_p: usize) -> u32 {
    S_FALSE
}

// IPropertyBag.

unsafe extern "C" fn read(p: usize, name: *const u16, v: usize, _log: usize) -> u32 {
    if name.is_null() || v == 0 {
        return E_POINTER;
    }
    let (d, name) = (&this::<Device>(p).v, lossy(&wide_at(name)));
    let s = match &*name.to_ascii_lowercase() {
        "friendlyname" | "description" => d.name.clone(),
        "devicepath" => d.path.clone(),
        "clsid" => crate::guid_text(&crate::classes::KS_PROXY),
        _ => {
            crate::log!("no property {name}");
            return NO_PROPERTY;
        }
    };
    // VT_BSTR; a wish for anything else is an error.
    if !matches!(rd(v, 0) as u16, 0 | 8) {
        return 0x8002_0005; // DISP_E_TYPEMISMATCH
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    put(v as *mut u16, 8);
    wrp(v, 8, unsafe { SysAllocStringLen(w.as_ptr(), w.len() as u32) });
    S_OK
}

com_thunks! {
    __cap_de_class => create_class, 16;
    __cap_de_parse => parse, 20;
    __cap_mk_class => class_id, 8;
    __cap_mk_dirty => not_dirty, 4;
    __cap_mk_object => bind_object, 20;
    __cap_mk_storage => bind_storage, 20;
    __cap_mk_reduce => itself, 20;
    __cap_mk_parts => no_parts, 12;
    __cap_mk_equal => is_equal, 8;
    __cap_mk_hash => hash, 8;
    __cap_mk_running => is_running, 16;
    __cap_mk_inverse => no_inverse, 8;
    __cap_mk_name => name, 16;
    __cap_mk_system => no_system, 8;
    __cap_bag_read => read, 16;
}

static ENUMERATOR: &[Def] = &[
    Def { iids: &[IID_CREATEDEVENUM], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_de_class] },
    Def { iids: &[IID_PARSEDISPLAYNAME], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_de_parse] },
];

static MONIKER: &[Def] = &[
    Def {
        iids: &[IID_MONIKER, IID_PERSISTSTREAM, IID_IPERSIST],
        vtbl: &[
            __cap_query,
            __cap_addref,
            __cap_release,
            __cap_mk_class,
            __cap_mk_dirty,
            __cap_none1,
            __cap_none2,
            __cap_none1,
            __cap_mk_object,
            __cap_mk_storage,
            __cap_mk_reduce,
            // ComposeWith.
            __cap_none3,
            __cap_mk_parts,
            __cap_mk_equal,
            __cap_mk_hash,
            __cap_mk_running,
            // GetTimeOfLastChange.
            __cap_none3,
            __cap_mk_inverse,
            // CommonPrefixWith, RelativePathTo.
            __cap_none2,
            __cap_none2,
            __cap_mk_name,
            // ParseDisplayName.
            __cap_none5,
            __cap_mk_system,
        ],
    },
    Def { iids: &[IID_PROPERTYBAG], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_bag_read, __cap_none2] },
];
