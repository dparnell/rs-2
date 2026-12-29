//! W32HLINK.DLL: HLINK.DLL of rs2's Win32 layer (docs/WIN32.md,
//! "Hyperlinks"): hyperlink objects and the history of documents visited.
//! Office makes one for every jump; PowerPoint's slide show for each
//! slide it goes to.
//!
//! - com.rs: thunks, other objects' methods, strings, monikers, streams;
//! - link.rs: the hyperlink object (IHlink, IPersistStream);
//! - browse.rs: the browse context (IHlinkBrowseContext).
//!
//! Not here: aggregation, hyperlinks from the clipboard's data, Internet
//! shortcuts (.url files) and extension services.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod browse;
pub mod com;
mod link;
#[cfg(target_arch = "x86")]
mod thunks;

use alloc::vec::Vec;

use com::*;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// The new object `o` as `iid` for the caller, its first reference gone.
fn hand_out(o: usize, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let o = Ref::take(o);
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if outer != 0 {
        trace(format_args!("aggregation: not here"));
        return CLASS_E_NOAGGREGATION;
    }
    o.map_or(E_FAIL, |o| call(o.get(), 0, &[iid as usize, out as usize]))
}

/// HlinkCreateFromMoniker(target (null: within the container), location,
/// friendly name, site, its data, outer, iid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkCreateFromMoniker(mk: usize, loc: usize, name: usize, site: usize, data: u32, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let d = link::Data { target: Ref::of(mk), location: wide_some(loc), friendly: wide_some(name), ..Default::default() };
    if tracing() {
        trace(format_args!("HlinkCreateFromMoniker {} # {} {}", show(&name_of(mk)), show(&d.location), show(&d.friendly)));
    }
    hand_out(link::new(d, site, data), outer, iid, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkCreateFromString(target: usize, loc: usize, name: usize, site: usize, data: u32, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let t = wide_some(target);
    let mut d = link::Data { location: wide_some(loc), friendly: wide_some(name), ..Default::default() };
    if tracing() {
        trace(format_args!("HlinkCreateFromString {} # {} {}", show(&t), show(&d.location), show(&d.friendly)));
    }
    d.target = t.and_then(|s| moniker_of(&s));
    hand_out(link::new(d, site, data), outer, iid, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkCreateFromData(_data: usize, _site: usize, _site_data: u32, _outer: usize, _iid: *const Guid, out: *mut usize) -> u32 {
    put(out, 0);
    0x8004_0064 // DV_E_FORMATETC
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkQueryCreateFromData(_data: usize) -> u32 {
    S_FALSE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkCreateBrowseContext(outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if tracing() {
        trace(format_args!("HlinkCreateBrowseContext"));
    }
    hand_out(browse::new(), outer, iid, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkClone(l: usize, iid: *const Guid, site: usize, data: u32, out: *mut usize) -> u32 {
    if l == 0 {
        return E_INVALIDARG;
    }
    hand_out(link::new(link::data_of(l), site, data), 0, iid, out)
}

/// HlinkNavigate(link, frame, flags, bind context, callback, browse
/// context): through the frame, if there is one.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkNavigate(l: usize, frame: usize, fl: u32, bc: usize, bscb: usize, hbc: usize) -> u32 {
    if frame != 0 {
        // IHlinkFrame::Navigate
        return call(frame, 5, &[fl as usize, bc, bscb, l]);
    }
    if l == 0 {
        return E_INVALIDARG;
    }
    call(l, 14, &[fl as usize, bc, bscb, hbc])
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkNavigateToStringReference(target: usize, loc: usize, site: usize, data: u32, frame: usize, fl: u32, bc: usize, bscb: usize, hbc: usize) -> u32 {
    let mut l = 0usize;
    let r = unsafe { HlinkCreateFromString(target, loc, 0, site, data, 0, &IID_IHLINK, &mut l) };
    match Ref::take(l) {
        Some(l) => unsafe { HlinkNavigate(l.get(), frame, fl, bc, bscb, hbc) },
        None => r,
    }
}

/// HlinkOnNavigate: a target tells the browse context and the frame where
/// it has gone.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkOnNavigate(frame: usize, hbc: usize, fl: u32, mk: usize, loc: usize, name: usize, id: *mut u32) -> u32 {
    if hbc != 0 {
        let r = call(hbc, 9, &[fl as usize, mk, loc, name, id as usize]);
        if failed(r) {
            return r;
        }
    }
    if frame != 0 {
        return call(frame, 6, &[fl as usize, mk, loc, name, 0]);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkUpdateStackItem(frame: usize, hbc: usize, id: u32, mk: usize, loc: usize, name: usize) -> u32 {
    if hbc != 0 {
        let r = call(hbc, 10, &[id as usize, mk, loc, name]);
        if failed(r) {
            return r;
        }
    }
    if frame != 0 {
        return call(frame, 7, &[id as usize, mk, loc, name]);
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkOnRenameDocument(_reserved: u32, hbc: usize, old: usize, new: usize) -> u32 {
    browse::rename(hbc, old, new);
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkResolveMonikerForData(_mk: usize, _reserved: u32, _bc: usize, _n: u32, _fmts: usize, _bscb: usize, _base: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkResolveStringForData(_s: usize, _reserved: u32, _bc: usize, _n: u32, _fmts: usize, _bscb: usize, _base: usize) -> u32 {
    E_NOTIMPL
}

/// OleSaveToStreamEx(object, stream, clear dirty): its class, then it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleSaveToStreamEx(unk: usize, stm: usize, clear: u32) -> u32 {
    if stm == 0 {
        return E_INVALIDARG;
    }
    let Some(p) = query(unk, &IID_IPERSISTSTREAM).and_then(Ref::take) else { return E_NOINTERFACE };
    let r = write(stm, &class_of(p.get()));
    if failed(r) {
        return r;
    }
    call(p.get(), 6, &[stm, clear as usize])
}

/// HlinkParseDisplayName(bind context, name, no absolute, eaten, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkParseDisplayName(_bc: usize, s: usize, _rel: u32, eaten: *mut u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    let Some(s) = wide_some(s) else { return E_INVALIDARG };
    match moniker_of(&s) {
        Some(m) => {
            put(eaten, s.len() as u32);
            put(out, m.give());
            S_OK
        }
        None => 0x8004_01E4, // MK_E_SYNTAX
    }
}

/// HLSR_HOME, HLSR_SEARCHPAGE, HLSR_HISTORYFOLDER.
struct Special(core::cell::UnsafeCell<[Vec<u16>; 3]>);
unsafe impl Sync for Special {}
static SPECIAL: Special = Special(core::cell::UnsafeCell::new([Vec::new(), Vec::new(), Vec::new()]));

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkSetSpecialReference(which: u32, s: usize) -> u32 {
    if which > 2 {
        return E_INVALIDARG;
    }
    unsafe { (*SPECIAL.0.get())[which as usize] = wide(s).unwrap_or_default() };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkGetSpecialReference(which: u32, out: *mut usize) -> u32 {
    if out.is_null() || which > 2 {
        return E_INVALIDARG;
    }
    let s = unsafe { &(*SPECIAL.0.get())[which as usize] };
    put(out, task_str(Some(s).filter(|s| !s.is_empty()).map(|s| &s[..])));
    if s.is_empty() { E_FAIL } else { S_OK }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkCreateShortcut(_fl: u32, _l: usize, _dir: usize, _file: usize, _out: usize, _reserved: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkCreateShortcutFromMoniker(_fl: u32, _mk: usize, _loc: usize, _dir: usize, _file: usize, _out: usize, _reserved: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkCreateShortcutFromString(_fl: u32, _s: usize, _loc: usize, _dir: usize, _file: usize, _out: usize, _reserved: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkResolveShortcut(_file: usize, _site: usize, _data: usize, _outer: usize, _iid: usize, out: *mut usize) -> u32 {
    put(out, 0);
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkResolveShortcutToMoniker(_file: usize, mk: *mut usize, loc: *mut usize) -> u32 {
    put(mk, 0);
    put(loc, 0);
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkResolveShortcutToString(_file: usize, s: *mut usize, loc: *mut usize) -> u32 {
    put(s, 0);
    put(loc, 0);
    E_NOTIMPL
}

/// HlinkIsShortcut(file name): a .url file's name.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkIsShortcut(file: usize) -> u32 {
    let Some(s) = wide(file) else { return E_INVALIDARG };
    let end: Vec<u8> = s[s.len().saturating_sub(4)..].iter().map(|&c| (c as u8).to_ascii_lowercase()).collect();
    if end == b".url" { S_OK } else { S_FALSE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkGetValueFromParams(_params: usize, _name: usize, out: *mut usize) -> u32 {
    put(out, 0);
    E_NOTIMPL
}

/// HlinkTranslateURL(url, flags, out): as it is.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkTranslateURL(_url: usize, _fl: u32, out: *mut usize) -> u32 {
    put(out, 0);
    S_FALSE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HlinkCreateExtensionServices(_headers: usize, _hwnd: usize, _user: usize, _password: usize, _outer: usize, _iid: usize, out: *mut usize) -> u32 {
    put(out, 0);
    E_NOTIMPL
}

/// HlinkPreprocessMoniker(bind context, moniker, out): as it is.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HlinkPreprocessMoniker(_bc: usize, mk: usize, out: *mut usize) -> u32 {
    if mk == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    add_ref(mk);
    put(out, mk);
    S_OK
}

// ---- The class factories ----

#[repr(C)]
struct Factory {
    vtbl: *const Fp,
    browse: bool,
}
unsafe impl Sync for Factory {}

static LINKS: Factory = Factory { vtbl: FACTORY_VTBL.0.as_ptr(), browse: false };
static CONTEXTS: Factory = Factory { vtbl: FACTORY_VTBL.0.as_ptr(), browse: true };

unsafe extern "C" fn f_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    let ok = g == IID_IUNKNOWN || g == IID_ICLASSFACTORY;
    put(o, if ok { this } else { 0 });
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "C" fn f_ref(_this: usize) -> u32 {
    1
}

unsafe extern "C" fn f_create(this: &Factory, outer: usize, iid: *const Guid, o: *mut usize) -> u32 {
    hand_out(if this.browse { browse::new() } else { link::new(Default::default(), 0, 0) }, outer, iid, o)
}

unsafe extern "C" fn f_lock(_this: usize, _on: u32) -> u32 {
    S_OK
}

com_thunks! {
    __f_qi => f_qi, 12;
    __f_ref => f_ref, 4;
    __f_create => f_create, 16;
    __f_lock => f_lock, 8;
}

static FACTORY_VTBL: Vtbl<5> = Vtbl([__f_qi, __f_ref, __f_ref, __f_create, __f_lock]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let c = unsafe { clsid.read_unaligned() };
    let f = match c {
        CLSID_STDHLINK => &LINKS,
        CLSID_STDHLINKBROWSECONTEXT => &CONTEXTS,
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    unsafe { f_qi(f as *const Factory as usize, iid, out) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

/// rs2's registry has the classes from the start (userland/registry).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllRegisterServer() -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllUnregisterServer() -> u32 {
    S_OK
}
