//! W32CAP.DLL: webcams for rs2's Win32 layer (docs/WIN32.md "Webcams").
//!
//! - AVICAP32.DLL's capture window (avicap.rs, live.rs, dialogs.rs);
//! - DirectShow's part that shows a camera and hands its pictures to a
//!   program: QUARTZ.DLL's filter graph (graph.rs), clock, memory and
//!   video renderer, DEVENUM.DLL's list of the cameras (devenum.rs),
//!   QCAP.DLL's graph builder (builder.rs), QEDIT.DLL's sample grabber
//!   and null renderer (filter.rs).
//!
//! The pictures come from `\DEV\CAMERA$` (docs/CAMERA.md).
//!
//! One source for both widths: userland-win64/w32cap has the 64-bit DLL.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

#[macro_use]
mod com;
#[macro_use]
mod sys;

mod avicap;
mod builder;
#[allow(dead_code)]
#[path = "../../camera/src/cam.rs"]
mod cam;
mod capture;
mod clock;
mod devenum;
mod dialogs;
mod enums;
mod filter;
mod graph;
mod live;
mod paint;
mod pix;
mod render;
mod sample;
#[cfg(target_arch = "x86")]
mod thunks;
mod types;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use com::*;

/// The size of an address, or of a handle in Win64.
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: Win32's, Win64's.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 4 { o32 } else { o64 }
}

#[cfg(target_arch = "x86")]
static HMOD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cfg(target_arch = "x86")]
pub fn hmod() -> usize {
    HMOD.load(core::sync::atomic::Ordering::Relaxed) as usize
}
#[cfg(target_arch = "x86_64")]
pub fn hmod() -> usize {
    unsafe extern "C" {
        static __ImageBase: u8;
    }
    &raw const __ImageBase as usize
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    #[cfg(target_arch = "x86")]
    if _flag == 0 {
        HMOD.store(_hmod, core::sync::atomic::Ordering::Relaxed);
    }
    1
}

pub fn guid_text(g: &Guid) -> alloc::string::String {
    let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let d2 = u16::from_le_bytes([g[4], g[5]]);
    let d3 = u16::from_le_bytes([g[6], g[7]]);
    alloc::format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}", g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15])
}

/// The classes' numbers. userland/registry has the ones CoCreateInstance
/// finds, with the DLL each is in.
pub mod classes {
    use crate::com::{Guid, guid};

    const fn quartz(n: u32) -> Guid {
        guid(0xe436_eb00 + n, 0x524f, 0x11ce, [0x9f, 0x53, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70])
    }

    const fn edit(n: u32) -> Guid {
        guid(0xc1f4_0000 + n, 0x3f08, 0x11d3, [0x9f, 0x0b, 0, 0x60, 0x08, 0x03, 0x9e, 0x37])
    }

    pub const FILTER_GRAPH: Guid = quartz(0xb3);
    pub const FILTER_GRAPH_NO_THREAD: Guid = quartz(0xb8);
    pub const SYSTEM_CLOCK: Guid = quartz(0xb1);
    pub const MEMORY_ALLOCATOR: Guid = guid(0x1e65_1cc0, 0xb199, 0x11d0, [0x82, 0x12, 0, 0xc0, 0x4f, 0xc3, 0x2c, 0x45]);
    pub const VIDEO_RENDERER: Guid = guid(0x70e1_02b0, 0x5556, 0x11ce, [0x97, 0xc0, 0, 0xaa, 0, 0x55, 0x59, 0x5a]);
    pub const VIDEO_RENDERER_DEFAULT: Guid = guid(0x6bc1_cffa, 0x8fc1, 0x4261, [0xac, 0x22, 0xcf, 0xb4, 0xcc, 0x38, 0xdb, 0x50]);
    pub const AVI_DECOMPRESSOR: Guid = guid(0xcf49_d4e0, 0x1115, 0x11ce, [0xb0, 0x3a, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70]);
    pub const COLOUR: Guid = guid(0x1643_e180, 0x90f5, 0x11ce, [0x97, 0xd5, 0, 0xaa, 0, 0x55, 0x59, 0x5a]);
    pub const MJPEG_DECOMPRESSOR: Guid = guid(0x3010_56d0, 0x6dff, 0x11d2, [0x9e, 0xeb, 0, 0x60, 0x08, 0x03, 0x9e, 0x37]);
    pub const DEVICE_ENUM: Guid = guid(0x62be_5d10, 0x60eb, 0x11d0, [0xbd, 0x3b, 0, 0xa0, 0xc9, 0x11, 0xce, 0x86]);
    pub const DEVICE_MONIKER: Guid = guid(0x4315_d437, 0x5b8c, 0x11d0, [0xbd, 0x3b, 0, 0xa0, 0xc9, 0x11, 0xce, 0x86]);
    pub const SAMPLE_GRABBER: Guid = edit(0xa0);
    pub const NULL_RENDERER: Guid = edit(0xa4);
    pub const CAPTURE_BUILDER: Guid = guid(0xbf87_b6e1, 0x8c27, 0x11d0, [0xb3, 0xf0, 0, 0xaa, 0, 0x37, 0x61, 0xc5]);
    /// What Windows says a camera's filter is.
    pub const KS_PROXY: Guid = guid(0x17cc_a71b, 0xecd7, 0x11d0, [0xb9, 0x08, 0, 0xa0, 0xc9, 0x22, 0x31, 0x96]);
}

// ---- The class factory ----

const CLASSES: [Guid; 14] = {
    use classes::*;
    [
        FILTER_GRAPH,
        FILTER_GRAPH_NO_THREAD,
        SYSTEM_CLOCK,
        MEMORY_ALLOCATOR,
        VIDEO_RENDERER,
        VIDEO_RENDERER_DEFAULT,
        AVI_DECOMPRESSOR,
        COLOUR,
        MJPEG_DECOMPRESSOR,
        DEVICE_ENUM,
        DEVICE_MONIKER,
        SAMPLE_GRABBER,
        NULL_RENDERER,
        CAPTURE_BUILDER,
    ]
};

fn new_object(clsid: &Guid) -> Option<Ref> {
    use classes::*;
    Some(match *clsid {
        FILTER_GRAPH | FILTER_GRAPH_NO_THREAD => graph::new(),
        SYSTEM_CLOCK => clock::new(),
        MEMORY_ALLOCATOR => sample::new_allocator(),
        DEVICE_ENUM | DEVICE_MONIKER => devenum::new(),
        CAPTURE_BUILDER => builder::new(),
        _ => return filter::of_class(clsid),
    })
}

unsafe extern "C" fn create(p: usize, outer: usize, iid: usize, o: *mut usize) -> u32 {
    if o.is_null() || iid == 0 {
        return E_POINTER;
    }
    sys::put(o, 0);
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let clsid = &this::<Guid>(p).v;
    log!("new {}", guid_text(clsid));
    let Some(n) = new_object(clsid) else { return E_OUTOFMEMORY };
    call(n.get(), 0, &[iid, o as usize])
}

unsafe extern "C" fn lock(_p: usize, _on: i32) -> u32 {
    S_OK
}

com_thunks! {
    __cap_cf_create => create, 16;
    __cap_cf_lock => lock, 8;
}

static FACTORY: &[Def] = &[Def { iids: &[IID_ICLASSFACTORY], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_cf_create, __cap_cf_lock] }];

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetClassObject(clsid: usize, iid: usize, o: *mut usize) -> u32 {
    if o.is_null() || clsid == 0 || iid == 0 {
        return E_POINTER;
    }
    sys::put(o, 0);
    let c = guid_at(clsid);
    if !CLASSES.contains(&c) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f = make("class factory", FACTORY, c).take();
    call(f.get(), 0, &[iid, o as usize])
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

/// What an error of DirectShow's is, in words.
fn error_text(hr: u32) -> Option<&'static str> {
    Some(match hr {
        filter::INVALIDMEDIATYPE => "An invalid media type was specified.",
        0x8004_0204 => "One of the specified pins is connected already.",
        0x8004_0207 => "There is no common media type between these pins.",
        filter::NOT_CONNECTED => "The operation cannot be performed because the pins are not connected.",
        filter::NOT_FOUND => "An object or name was not found.",
        graph::CANNOT_CONNECT => "No combination of intermediate filters could be found to make the connection.",
        graph::CANNOT_RENDER => "No combination of filters could be found to render the stream.",
        filter::NOT_STOPPED => "The operation could not be performed because the filter is not stopped.",
        0x8004_0227 => "The operation could not be performed because the filter is in the wrong state.",
        0x8004_022a => "The media type is not accepted.",
        filter::CANT_CUE => "The filter graph cannot be cued because it has live sources.",
        graph::DUPLICATE_NAME => "An attempt to add a filter with a duplicate name succeeded with a modified name.",
        _ => return None,
    })
}

fn give_error(hr: u32, p: usize, n: u32, wide: bool) -> u32 {
    match error_text(hr) {
        Some(s) if sys::give_text(p, n as usize, s, wide) => s.len().min(n as usize - 1) as u32,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AMGetErrorTextA(hr: u32, p: usize, n: u32) -> u32 {
    give_error(hr, p, n, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AMGetErrorTextW(hr: u32, p: usize, n: u32) -> u32 {
    give_error(hr, p, n, true)
}
