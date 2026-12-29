//! W32GDIP.DLL: GDIPLUS.DLL of rs2's Win32 layer (docs/WIN32.md, "GDI+"):
//! the flat API that GDI+'s C++ classes and .NET's System.Drawing call.
//!
//! - graphics.rs: what is drawn on (a DC, a picture), its state, shapes,
//!   text and pictures onto it;
//! - path.rs, pen.rs, brush.rs, region.rs, matrix.rs: those objects;
//! - font.rs: families, fonts, formats, laying text out;
//! - image.rs: pictures, their files, pixels, properties; attrs.rs: what
//!   is done to their colours; metafile.rs: EMF and WMF;
//! - the drawing itself: crates/gdip; the files: crates/wic.
//!
//! An object is the address of a Rust one. Not here: effects, EMF+
//! records (a metafile's are made of what GDI can say), colour profiles.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments, clippy::not_unsafe_ptr_arg_deref)]

extern crate alloc;
extern crate os2;

mod attrs;
mod brush;
mod font;
mod graphics;
mod image;
mod ints;
mod matrix;
mod metafile;
mod path;
mod pen;
mod region;
#[cfg(target_arch = "x86")]
mod thunks;
mod win;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use alloc::alloc::{Layout, alloc, dealloc};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// The size of a pointer (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

/// A handle to return, or for a structure: sign-extended in Win64.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

pub type Status = u32;
pub const OK: Status = 0;
pub const ERROR: Status = 1;
pub const INVALID: Status = 2;
pub const NO_MEMORY: Status = 3;
pub const BUSY: Status = 4;
pub const SMALL_BUFFER: Status = 5;
pub const NOT_IMPLEMENTED: Status = 6;
pub const WIN32: Status = 7;
pub const WRONG_STATE: Status = 8;
pub const NO_FILE: Status = 10;
pub const OVERFLOW: Status = 11;
pub const UNKNOWN_FORMAT: Status = 13;
pub const NO_FAMILY: Status = 14;
pub const NO_STYLE: Status = 15;
pub const NOT_TRUETYPE: Status = 16;
pub const NO_PROPERTY: Status = 19;

/// The object a handle is, or InvalidParameter.
#[macro_export]
macro_rules! get {
    ($p:expr) => {
        match unsafe { $p.as_mut() } {
            Some(o) => o,
            None => return $crate::INVALID,
        }
    };
}

/// Hand out a new object.
pub fn give<T>(o: *mut *mut T, v: T) -> Status {
    if o.is_null() {
        return INVALID;
    }
    unsafe { *o = Box::into_raw(Box::new(v)) };
    OK
}

pub fn free<T>(p: *mut T) -> Status {
    if p.is_null() {
        return INVALID;
    }
    drop(unsafe { Box::from_raw(p) });
    OK
}

pub fn put<T>(p: *mut T, v: T) -> Status {
    if p.is_null() {
        return INVALID;
    }
    unsafe { p.write_unaligned(v) };
    OK
}

/// `n` things of the caller's.
pub fn many<'a, T>(p: *const T, n: i32) -> Option<&'a [T]> {
    if n < 0 || (p.is_null() && n > 0) {
        return None;
    }
    Some(if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n as usize) } })
}

pub fn many_mut<'a, T>(p: *mut T, n: i32) -> Option<&'a mut [T]> {
    if n < 0 || (p.is_null() && n > 0) {
        return None;
    }
    Some(if n == 0 { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(p, n as usize) } })
}

/// A string of `n` characters, or (-1) up to its NUL.
pub fn text(p: *const u16, n: i32) -> Vec<u16> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    while n < 0 || i < n as usize {
        let c = unsafe { p.add(i).read_unaligned() };
        if c == 0 {
            break;
        }
        v.push(c);
        i += 1;
    }
    v
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PointI {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub type P = gdip::geom::P;
pub use gdip::geom::{Matrix, R};

pub fn pt(p: &PointF) -> P {
    (p.x as f64, p.y as f64)
}
pub fn ptf(p: P) -> PointF {
    PointF { x: p.0 as f32, y: p.1 as f32 }
}
pub fn pts(p: *const PointF, n: i32) -> Option<Vec<P>> {
    many(p, n).map(|v| v.iter().map(pt).collect())
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> R {
    R::new(x as f64, y as f64, w as f64, h as f64)
}
pub fn rectf(r: &RectF) -> R {
    rect(r.x, r.y, r.w, r.h)
}
pub fn to_rectf(r: R) -> RectF {
    RectF { x: r.x as f32, y: r.y as f32, w: r.w as f32, h: r.h as f32 }
}

/// Pixels in a unit (Unit), `dpi` of them in an inch.
pub fn unit(u: u32, dpi: f64) -> f64 {
    match u {
        3 => dpi / 72.0,
        4 => dpi,
        5 => dpi / 300.0,
        6 => dpi / 25.4,
        _ => 1.0,
    }
}

/// The screen's pixels an inch.
pub fn screen_dpi() -> f64 {
    96.0
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

// ---- Starting, memory ----

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn __w32t_GdiplusNotificationHook();
    fn __w32t_GdiplusNotificationUnhook();
}
#[cfg(target_arch = "x86_64")]
use {GdiplusNotificationHook as __w32t_GdiplusNotificationHook, GdiplusNotificationUnhook as __w32t_GdiplusNotificationUnhook};

/// GdiplusStartupInput.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StartupInput {
    version: u32,
    _debug: usize,
    no_thread: i32,
    _no_codecs: i32,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiplusStartup(token: *mut usize, input: *const StartupInput, output: *mut usize) -> Status {
    if token.is_null() || input.is_null() {
        return INVALID;
    }
    let i = unsafe { input.read_unaligned() };
    if i.version != 1 && i.version != 2 {
        return 17;
    }
    if i.no_thread != 0 {
        // The program calls the hooks itself.
        if output.is_null() {
            return INVALID;
        }
        unsafe {
            output.write_unaligned(__w32t_GdiplusNotificationHook as *const () as usize);
            output.add(1).write_unaligned(__w32t_GdiplusNotificationUnhook as *const () as usize);
        }
    }
    put(token, 0x5253_3247)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiplusShutdown(_token: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiplusNotificationHook(token: *mut usize) -> Status {
    put(token, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiplusNotificationUnhook(_token: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAlloc(n: usize) -> *mut u8 {
    // The size goes before it.
    let Ok(l) = Layout::from_size_align(n + 16, 16) else { return core::ptr::null_mut() };
    unsafe {
        let p = alloc(l);
        if p.is_null() {
            return p;
        }
        *(p as *mut usize) = n;
        p.add(16)
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFree(p: *mut u8) {
    if !p.is_null() {
        unsafe {
            let p = p.sub(16);
            dealloc(p, Layout::from_size_align_unchecked(*(p as *const usize) + 16, 16));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTestControl(_c: u32, _p: usize) -> Status {
    OK
}
