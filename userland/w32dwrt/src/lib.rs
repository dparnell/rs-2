//! W32DWRT.DLL: DWRITE of rs2's Win32 layer, DirectWrite's part that
//! programs which lay out their text themselves use (docs/WIN32.md,
//! "DirectWrite"): Chromium and with it IntelliJ's web browser.
//!
//! - lib.rs: DWriteCreateFactory and the factory;
//! - file.rs: font files, by path or from a program's own loader;
//! - objects.rs: the installed fonts (Windows' Fonts folder) as
//!   collections, families, fonts and font sets; names, rendering
//!   parameters, fallback, GDI's LOGFONT;
//! - face.rs: a face's metrics, glyphs, tables and outlines;
//! - glyphs.rs: a run of glyphs as an alpha texture;
//! - vtbl.rs: the vtables (tools/scripts/gen_dwrite_vtbl.py), whose
//!   missing methods log their names and fail. Text formats, layouts and
//!   the text analyser are not there.
//!
//! TrueType outlines only, by crates/gpi, without hinting. `SET
//! W32DWRT=1` traces.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;
extern crate os2;

#[path = "../../w32wic/src/com.rs"]
#[allow(dead_code)]
pub mod com;
mod face;
mod file;
mod glyphs;
mod objects;
#[cfg(target_arch = "x86")]
mod thunks;
mod vtbl;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use alloc::vec::Vec;

use com::*;

/// The size of a pointer (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// DirectWrite's own failures.
pub const FILEFORMAT: u32 = 0x8898_5000;
pub const NOFONT: u32 = 0x8898_5002;
pub const FILENOTFOUND: u32 = 0x8898_5003;
pub const FILEACCESS: u32 = 0x8898_5004;
pub const INSUFFICIENT_BUFFER: u32 = 0x8007_007a;

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
}

unsafe extern "C" {
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
}

pub fn tracing() -> bool {
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        ON.store((unsafe { os2::DosScanEnv(b"W32DWRT\0".as_ptr(), &mut p) } == 0) as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

pub fn trace(a: core::fmt::Arguments) {
    if tracing() {
        unsafe { OutputDebugStringA(alloc::format!("dwrite: {a}\0").as_ptr()) };
    }
}

/// QueryInterface of an object: `iids` are its interfaces.
pub fn query(this: usize, iid: *const Guid, o: *mut usize, iids: &[Guid], what: &str) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { iid.read_unaligned() };
    let has = g == IID_IUNKNOWN || iids.contains(&g);
    if has {
        add_ref(this);
    } else {
        trace(format_args!("{what} has no interface {:08x}", u32::from_le_bytes([g[0], g[1], g[2], g[3]])));
    }
    put(o, if has { this } else { 0 });
    if has { S_OK } else { E_NOINTERFACE }
}

/// A method that is not there: its name goes to the kernel's log.
pub(crate) unsafe extern "C" fn missing(name: *const u8) -> u32 {
    let n = unsafe { core::ffi::CStr::from_ptr(name.cast()) }.to_str().unwrap_or("?");
    unsafe { Rs2DebugTrace(alloc::format!("w32dwrt: {n} is not implemented\0").as_ptr()) };
    E_NOTIMPL
}

/// The same for methods that return a count, a value or nothing.
#[allow(dead_code)]
pub(crate) unsafe extern "C" fn missing0(name: *const u8) -> u32 {
    unsafe { missing(name) };
    0
}

/// `dw_stubs! { symbol, argument bytes, name, function; ... }`: vtable
/// entries that call `function` with the name.
#[macro_export]
macro_rules! dw_stubs {
    ($($t:ident, $n:expr, $name:literal, $f:ident;)*) => {
        $(
            #[cfg(target_arch = "x86_64")]
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)), concat!(stringify!($t), ":"),
                "lea rcx, [rip + 2f]", "jmp {f}", "2:", concat!(".asciz \"", $name, "\""),
                f = sym $crate::$f);
            #[cfg(target_arch = "x86")]
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)), concat!(stringify!($t), ":"),
                "push ebp", "mov ebp, esp", "and esp, -16", "sub esp, 12",
                concat!("lea eax, [", stringify!($t), "_name]"), "push eax", "call {f}", "leave", "ret {n}",
                concat!(stringify!($t), "_name:"), concat!(".asciz \"", $name, "\""),
                f = sym $crate::$f, n = const $n);
        )*
        unsafe extern "C" {
            $( pub fn $t(); )*
        }
    };
}

/// Wide text up to its NUL.
pub unsafe fn wide(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if !p.is_null() {
        let mut i = 0;
        while let c @ 1.. = unsafe { *p.add(i) } {
            v.push(c);
            i += 1;
        }
    }
    v
}

pub fn text(p: *const u16) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(&unsafe { wide(p) })
}

// ---- The factory ----

/// DWriteCreateFactory. A shared factory and an isolated one differ in
/// nothing here: the installed fonts are read once for both.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DWriteCreateFactory(_kind: u32, iid: *const Guid, o: *mut usize) -> u32 {
    let f = make(&vtbl::FACTORY, ());
    let r = query(f, iid, o, vtbl::FACTORY_IIDS, "factory");
    drop(Ref::take(f));
    r
}

pub(crate) unsafe extern "C" fn factory_GetSystemFontCollection(_this: usize, o: *mut usize, _check: i32) -> u32 {
    out(o, Ok(objects::system()))
}

pub(crate) unsafe extern "C" fn factory_GetSystemFontCollection3(_this: usize, _downloads: i32, o: *mut usize, _check: i32) -> u32 {
    out(o, Ok(objects::system()))
}

pub(crate) unsafe extern "C" fn factory_GetEudcFontCollection(_this: usize, o: *mut usize, _check: i32) -> u32 {
    out(o, Ok(objects::collection(Vec::new())))
}

pub(crate) unsafe extern "C" fn factory_CreateCustomFontCollection(this: usize, loader: usize, key: usize, n: u32, o: *mut usize) -> u32 {
    if loader == 0 {
        return E_INVALIDARG;
    }
    let mut e = 0;
    // IDWriteFontCollectionLoader::CreateEnumeratorFromKey
    let r = call(loader, 3, &[this, key, n as usize, addr(&mut e)]);
    if failed(r) {
        put(o, 0);
        return r;
    }
    let Some(e) = Ref::take(e) else { return out(o, Err(FILEFORMAT)) };
    let mut files = Vec::new();
    loop {
        let mut more = 0i32;
        let r = call(e.get(), 3, &[addr(&mut more)]);
        if failed(r) {
            return out(o, Err(r));
        }
        if more == 0 {
            break;
        }
        let mut f = 0;
        let r = call(e.get(), 4, &[addr(&mut f)]);
        if failed(r) {
            return out(o, Err(r));
        }
        files.extend(Ref::take(f));
    }
    trace(format_args!("a program's collection of {} files", files.len()));
    out(o, Ok(objects::collection(files)))
}

pub(crate) unsafe extern "C" fn factory_RegisterFontCollectionLoader(_this: usize, _loader: usize) -> u32 {
    S_OK
}
pub(crate) unsafe extern "C" fn factory_UnregisterFontCollectionLoader(_this: usize, _loader: usize) -> u32 {
    S_OK
}
pub(crate) unsafe extern "C" fn factory_RegisterFontFileLoader(_this: usize, _loader: usize) -> u32 {
    S_OK
}
pub(crate) unsafe extern "C" fn factory_UnregisterFontFileLoader(_this: usize, _loader: usize) -> u32 {
    S_OK
}

pub(crate) unsafe extern "C" fn factory_CreateFontFileReference(_this: usize, path: *const u16, _time: usize, o: *mut usize) -> u32 {
    if path.is_null() {
        return out(o, Err(E_INVALIDARG));
    }
    out(o, Ok(file::local(&unsafe { wide(path) })))
}

pub(crate) unsafe extern "C" fn factory_CreateCustomFontFileReference(_this: usize, key: *const u8, n: u32, loader: usize, o: *mut usize) -> u32 {
    let Some(l) = Ref::of(loader) else { return out(o, Err(E_INVALIDARG)) };
    let key = if key.is_null() { Vec::new() } else { unsafe { core::slice::from_raw_parts(key, n as usize) }.to_vec() };
    out(o, Ok(file::custom(l, key)))
}

pub(crate) unsafe extern "C" fn factory_CreateFontFace(_this: usize, _kind: u32, n: u32, files: *const usize, index: u32, sim: u32, o: *mut usize) -> u32 {
    if n == 0 || files.is_null() {
        return out(o, Err(E_INVALIDARG));
    }
    let Some(f) = Ref::of(unsafe { *files }) else { return out(o, Err(E_INVALIDARG)) };
    out(o, face::open(f, index, sim))
}

pub(crate) unsafe extern "C" fn factory_CreateRenderingParams(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::PARAMS, objects::Params::default())))
}
pub(crate) unsafe extern "C" fn factory_CreateMonitorRenderingParams(_this: usize, _monitor: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::PARAMS, objects::Params::default())))
}
pub(crate) unsafe extern "C" fn factory_CreateCustomRenderingParams(_this: usize, gamma: f32, contrast: f32, level: f32, geometry: u32, mode: u32, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::PARAMS, objects::Params { gamma, contrast, gray: contrast, level, geometry, mode, grid: 0 })))
}
pub(crate) unsafe extern "C" fn factory_CreateCustomRenderingParams1(_this: usize, gamma: f32, contrast: f32, gray: f32, level: f32, geometry: u32, mode: u32, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::PARAMS, objects::Params { gamma, contrast, gray, level, geometry, mode, grid: 0 })))
}
pub(crate) unsafe extern "C" fn factory_CreateCustomRenderingParams2(_this: usize, gamma: f32, contrast: f32, gray: f32, level: f32, geometry: u32, mode: u32, grid: u32, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::PARAMS, objects::Params { gamma, contrast, gray, level, geometry, mode, grid })))
}
pub(crate) unsafe extern "C" fn factory_CreateCustomRenderingParams3(this: usize, gamma: f32, contrast: f32, gray: f32, level: f32, geometry: u32, mode: u32, grid: u32, o: *mut usize) -> u32 {
    unsafe { factory_CreateCustomRenderingParams2(this, gamma, contrast, gray, level, geometry, mode, grid, o) }
}

pub(crate) unsafe extern "C" fn factory_GetGdiInterop(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::INTEROP, ())))
}

pub(crate) unsafe extern "C" fn factory_CreateGlyphRunAnalysis(_this: usize, run: *const glyphs::Run, ppd: f32, m: *const [f32; 6], mode: u32, _measure: u32, x: f32, y: f32, o: *mut usize) -> u32 {
    out(o, unsafe { glyphs::analyse(run, ppd, m, mode, 0, x, y) })
}
pub(crate) unsafe extern "C" fn factory_CreateGlyphRunAnalysis2(_this: usize, run: *const glyphs::Run, m: *const [f32; 6], mode: u32, _measure: u32, _grid: u32, aa: u32, x: f32, y: f32, o: *mut usize) -> u32 {
    out(o, unsafe { glyphs::analyse(run, 1.0, m, mode, aa, x, y) })
}
pub(crate) unsafe extern "C" fn factory_CreateGlyphRunAnalysis3(this: usize, run: *const glyphs::Run, m: *const [f32; 6], mode: u32, measure: u32, grid: u32, aa: u32, x: f32, y: f32, o: *mut usize) -> u32 {
    unsafe { factory_CreateGlyphRunAnalysis2(this, run, m, mode, measure, grid, aa, x, y, o) }
}

pub(crate) unsafe extern "C" fn factory_GetSystemFontFallback(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::FALLBACK, ())))
}

/// Which digits numbers are written with: always 0 to 9 here. (Skia asks
/// for one before it looks for a font with a character.)
pub(crate) unsafe extern "C" fn factory_CreateNumberSubstitution(_this: usize, _method: u32, _locale: usize, _ignore: i32, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::NUMBERS, ())))
}

/// No font here has colour glyphs: DWRITE_E_NOCOLOR.
pub(crate) unsafe extern "C" fn factory_TranslateColorGlyphRun(_this: usize, _x: f32, _y: f32, _run: usize, _desc: usize, _measure: u32, _m: usize, _palette: u32, o: *mut usize) -> u32 {
    out(o, Err(0x8898_500c))
}

pub(crate) unsafe extern "C" fn factory_GetSystemFontSet(_this: usize, o: *mut usize) -> u32 {
    let c = objects::system();
    let r = objects::set_of(c);
    drop(Ref::take(c));
    out(o, Ok(r))
}
