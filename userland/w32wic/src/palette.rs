//! IWICPalette and IWICColorContext.

use alloc::vec::Vec;

use wic::ops;

use crate::com::*;
use crate::com_thunks;
use crate::source;

const IID_PALETTE: Guid = wi(0x40);
const IID_CONTEXT: Guid = guid(0x3c613a02, 0x34b2, 0x44ea, [0x9a, 0x7c, 0x45, 0xae, 0xa9, 0xc6, 0xfd, 0x6d]);

pub struct Palette {
    kind: u32,
    c: Vec<u32>,
}

pub fn new(c: Vec<u32>) -> usize {
    make(&PALETTE_VTBL, Palette { kind: 0, c })
}

/// The colours of any IWICPalette.
pub fn colours(p: usize) -> Vec<u32> {
    let mut n = 0u32;
    call(p, 8, &[addr(&mut n)]);
    let mut v = alloc::vec![0u32; n.min(256) as usize];
    if n > 0 {
        call(p, 9, &[v.len(), v.as_mut_ptr() as usize, addr(&mut n)]);
    }
    v
}

unsafe extern "C" fn qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_PALETTE], "IWICPalette")
}

unsafe extern "C" fn predefined(this: &mut Obj<Palette>, kind: u32, clear: u32) -> u32 {
    let c = ops::fixed_palette(kind, clear != 0);
    if c.is_empty() {
        return E_INVALIDARG;
    }
    this.v = Palette { kind, c };
    S_OK
}

unsafe extern "C" fn custom(this: &mut Obj<Palette>, p: *const u32, n: u32) -> u32 {
    if n > 256 || (p.is_null() && n > 0) {
        return E_INVALIDARG;
    }
    this.v = Palette { kind: 0, c: (0..n as usize).map(|i| unsafe { p.add(i).read_unaligned() }).collect() };
    S_OK
}

unsafe extern "C" fn from_bitmap(this: &mut Obj<Palette>, s: usize, n: u32, clear: u32) -> u32 {
    if s == 0 || !(2..=256).contains(&n) {
        return E_INVALIDARG;
    }
    match source::frame_of(s) {
        Ok(f) => {
            this.v = Palette { kind: ops::MEDIAN_CUT, c: ops::made_palette(&f, n as usize, clear != 0) };
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "C" fn from_palette(this: &mut Obj<Palette>, p: usize) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    let mut kind = 0u32;
    call(p, 7, &[addr(&mut kind)]);
    this.v = Palette { kind, c: colours(p) };
    S_OK
}

unsafe extern "C" fn get_type(this: &Obj<Palette>, o: *mut u32) -> u32 {
    put(o, this.v.kind);
    S_OK
}

unsafe extern "C" fn count(this: &Obj<Palette>, o: *mut u32) -> u32 {
    put(o, this.v.c.len() as u32);
    S_OK
}

unsafe extern "C" fn get(this: &Obj<Palette>, n: u32, p: *mut u32, got: *mut u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let m = this.v.c.len().min(n as usize);
    this.v.c[..m].iter().enumerate().for_each(|(i, &c)| put(unsafe { p.add(i) }, c));
    put(got, m as u32);
    S_OK
}

unsafe extern "C" fn black_white(this: &Obj<Palette>, o: *mut u32) -> u32 {
    put(o, (this.v.kind == 2) as u32);
    S_OK
}

unsafe extern "C" fn greys(this: &Obj<Palette>, o: *mut u32) -> u32 {
    put(o, (10..=12).contains(&this.v.kind) as u32);
    S_OK
}

unsafe extern "C" fn alpha(this: &Obj<Palette>, o: *mut u32) -> u32 {
    put(o, this.v.c.iter().any(|c| c >> 24 != 255) as u32);
    S_OK
}

// ---- IWICColorContext ----

#[derive(Default)]
pub struct Context {
    /// 0: nothing yet, 1: a profile, 2: an Exif colour space.
    kind: u32,
    profile: Vec<u8>,
    exif: u32,
}

pub fn new_context() -> usize {
    make(&CONTEXT_VTBL, Context::default())
}

unsafe extern "C" fn c_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_CONTEXT], "IWICColorContext")
}

unsafe extern "C" fn c_file(this: &mut Obj<Context>, name: *const u16) -> u32 {
    match crate::stream::read_file(name) {
        Ok(profile) => {
            this.v = Context { kind: 1, profile, exif: 0 };
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "C" fn c_memory(this: &mut Obj<Context>, p: *const u8, n: u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    this.v = Context { kind: 1, profile: unsafe { core::slice::from_raw_parts(p, n as usize) }.to_vec(), exif: 0 };
    S_OK
}

unsafe extern "C" fn c_exif(this: &mut Obj<Context>, v: u32) -> u32 {
    this.v = Context { kind: 2, profile: Vec::new(), exif: v };
    S_OK
}

unsafe extern "C" fn c_type(this: &Obj<Context>, o: *mut u32) -> u32 {
    put(o, this.v.kind);
    S_OK
}

unsafe extern "C" fn c_bytes(this: &Obj<Context>, n: u32, p: *mut u8, got: *mut u32) -> u32 {
    let v = &this.v.profile;
    if this.v.kind != 1 {
        return NOT_INITIALIZED;
    }
    put(got, v.len() as u32);
    if !p.is_null() {
        if (n as usize) < v.len() {
            return SMALL_BUFFER;
        }
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p, v.len()) };
    }
    S_OK
}

unsafe extern "C" fn c_get_exif(this: &Obj<Context>, o: *mut u32) -> u32 {
    if this.v.kind != 2 {
        return NOT_INITIALIZED;
    }
    put(o, this.v.exif);
    S_OK
}

com_thunks! {
    __wic_pal_qi => qi, 12;
    __wic_pal_addref => addref, 4;
    __wic_pal_unref => unref::<Palette>, 4;
    __wic_pal_predefined => predefined, 12;
    __wic_pal_custom => custom, 12;
    __wic_pal_bitmap => from_bitmap, 16;
    __wic_pal_palette => from_palette, 8;
    __wic_pal_type => get_type, 8;
    __wic_pal_count => count, 8;
    __wic_pal_get => get, 16;
    __wic_pal_bw => black_white, 8;
    __wic_pal_greys => greys, 8;
    __wic_pal_alpha => alpha, 8;
    __wic_ctx_qi => c_qi, 12;
    __wic_ctx_unref => unref::<Context>, 4;
    __wic_ctx_file => c_file, 8;
    __wic_ctx_memory => c_memory, 12;
    __wic_ctx_exif => c_exif, 8;
    __wic_ctx_type => c_type, 8;
    __wic_ctx_bytes => c_bytes, 16;
    __wic_ctx_get_exif => c_get_exif, 8;
}

static PALETTE_VTBL: Vtbl<13> = Vtbl([
    __wic_pal_qi, __wic_pal_addref, __wic_pal_unref, __wic_pal_predefined, __wic_pal_custom, __wic_pal_bitmap, __wic_pal_palette, __wic_pal_type, __wic_pal_count, __wic_pal_get, __wic_pal_bw,
    __wic_pal_greys, __wic_pal_alpha,
]);

static CONTEXT_VTBL: Vtbl<9> =
    Vtbl([__wic_ctx_qi, __wic_pal_addref, __wic_ctx_unref, __wic_ctx_file, __wic_ctx_memory, __wic_ctx_exif, __wic_ctx_type, __wic_ctx_bytes, __wic_ctx_get_exif]);
