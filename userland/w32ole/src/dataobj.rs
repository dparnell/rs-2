//! OLE's clipboard (OleSetClipboard, OleGetClipboard...) on W32USER's,
//! copies of clipboard data (OleDuplicateData), and what can be made of a
//! data object.
//!
//! OleSetClipboard offers the data object's formats without data (delayed
//! rendering) under a hidden window of ours, which asks the object when a
//! program wants one. A storage or a stream goes there as the bytes of
//! its HGLOBAL, the compound file of the storage, and comes back as
//! either. OleGetClipboard's object asks the data object itself when this
//! process put it there.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IUNKNOWN};
use crate::typeinfo::Vtbl;
use crate::{call_method, thunk, Global, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

const IID_IDATAOBJECT: Guid = Guid::ole(0x0000_010e);
const IID_IENUMFORMATETC: Guid = Guid::ole(0x0000_0103);

const TYMED_HGLOBAL: u32 = 1;
const TYMED_ISTREAM: u32 = 4;
const TYMED_ISTORAGE: u32 = 8;
const TYMED_GDI: u32 = 16;
const TYMED_MFPICT: u32 = 32;
const TYMED_ENHMF: u32 = 64;

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;

const DV_E_FORMATETC: u32 = 0x8004_0064;
const DV_E_TYMED: u32 = 0x8004_0069;
const OLE_E_ADVISENOTSUPPORTED: u32 = 0x8004_0003;
const CLIPBRD_E_CANT_OPEN: u32 = 0x8004_01d0;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const OLE_S_STATIC: u32 = 0x0004_0001;
const DATA_S_SAMEFORMATETC: u32 = 0x0004_0130;

const WM_RENDERFORMAT: u32 = 0x305;
const WM_RENDERALLFORMATS: u32 = 0x306;
const WM_DESTROYCLIPBOARD: u32 = 0x307;

unsafe extern "stdcall" {
    #[link_name = "W32USER.OpenClipboard"]
    fn OpenClipboard(h: u32) -> i32;
    #[link_name = "W32USER.CloseClipboard"]
    fn CloseClipboard() -> i32;
    #[link_name = "W32USER.EmptyClipboard"]
    fn EmptyClipboard() -> i32;
    #[link_name = "W32USER.SetClipboardData"]
    fn SetClipboardData(f: u32, h: u32) -> u32;
    #[link_name = "W32USER.GetClipboardData"]
    fn GetClipboardData(f: u32) -> u32;
    #[link_name = "W32USER.IsClipboardFormatAvailable"]
    fn IsClipboardFormatAvailable(f: u32) -> i32;
    #[link_name = "W32USER.EnumClipboardFormats"]
    fn EnumClipboardFormats(f: u32) -> u32;
    #[link_name = "W32USER.GetClipboardOwner"]
    fn GetClipboardOwner() -> u32;
    #[link_name = "W32USER.RegisterClipboardFormatA"]
    fn RegisterClipboardFormatA(name: *const u8) -> u32;
    #[link_name = "W32USER.RegisterClassA"]
    fn RegisterClassA(c: *const u32) -> u32;
    #[link_name = "W32USER.CreateWindowExA"]
    fn CreateWindowExA(ex: u32, class: *const u8, title: *const u8, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, inst: u32, p: u32) -> u32;
    #[link_name = "W32USER.IsWindow"]
    fn IsWindow(h: u32) -> i32;
    #[link_name = "W32USER.DefWindowProcA"]
    fn DefWindowProcA(h: u32, m: u32, w: u32, l: u32) -> u32;
    #[link_name = "W32USER.CopyImage"]
    fn CopyImage(h: u32, ty: u32, cx: i32, cy: i32, fl: u32) -> u32;
    #[link_name = "W32USER.CopyMetaFileA"]
    fn CopyMetaFileA(h: u32, file: u32) -> u32;
    #[link_name = "W32USER.CopyEnhMetaFileA"]
    fn CopyEnhMetaFileA(h: u32, file: u32) -> u32;
    #[link_name = "W32USER.GetPaletteEntries"]
    fn GetPaletteEntries(h: u32, s: u32, n: u32, p: *mut u32) -> u32;
    #[link_name = "W32USER.CreatePalette"]
    fn CreatePalette(p: *const u32) -> u32;
    #[link_name = "W32KERN.GlobalAlloc"]
    fn GlobalAlloc(flags: u32, n: u32) -> u32;
    #[link_name = "W32KERN.GlobalLock"]
    fn GlobalLock(h: u32) -> u32;
    #[link_name = "W32KERN.GlobalUnlock"]
    fn GlobalUnlock(h: u32) -> i32;
    #[link_name = "W32KERN.GlobalSize"]
    fn GlobalSize(h: u32) -> u32;
    #[link_name = "W32KERN.GetCurrentThreadId"]
    fn GetCurrentThreadId() -> u32;
}

/// A FORMATETC: the format, the target device, aspect, lindex, tymed.
pub type Format = [u32; 5];

fn format(cf: u32, tymed: u32) -> Format {
    // DVASPECT_CONTENT, the whole of it.
    [cf, 0, 1, u32::MAX, tymed]
}

/// The FORMATETC at `p` (its first word holds 16 bits).
unsafe fn read_format(p: *const u32) -> Format {
    let mut f = [0u32; 5];
    unsafe { core::ptr::copy_nonoverlapping(p, f.as_mut_ptr(), 5) };
    f[0] &= 0xffff;
    f
}

// ---- Data ----

pub fn block_bytes(g: u32) -> Vec<u8> {
    unsafe {
        let n = GlobalSize(g) as usize;
        let p = GlobalLock(g);
        if p == 0 {
            return Vec::new();
        }
        let v = core::slice::from_raw_parts(p as *const u8, n).to_vec();
        GlobalUnlock(g);
        v
    }
}

/// Bytes into a block there is (as many as it has room for).
pub fn fill_block(g: u32, b: &[u8]) {
    unsafe {
        let n = b.len().min(GlobalSize(g) as usize);
        let p = GlobalLock(g);
        if p != 0 {
            core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, n);
            GlobalUnlock(g);
        }
    }
}

pub fn new_block(b: &[u8], flags: u32) -> u32 {
    unsafe {
        let g = GlobalAlloc(flags, b.len().max(1) as u32);
        let p = GlobalLock(g);
        if p == 0 {
            return 0;
        }
        core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len());
        GlobalUnlock(g);
        g
    }
}

const GMEM_MOVEABLE_SHARE: u32 = 0x2002;

/// OleDuplicateData(handle, format, flags): a copy of clipboard data.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleDuplicateData(h: u32, cf: u32, flags: u32) -> u32 {
    if h == 0 {
        return 0;
    }
    let flags = if flags == 0 { GMEM_MOVEABLE_SHARE } else { flags };
    match cf & 0xffff {
        CF_BITMAP => unsafe { CopyImage(h, 0, 0, 0, 0) },
        CF_ENHMETAFILE => unsafe { CopyEnhMetaFileA(h, 0) },
        CF_METAFILEPICT => {
            let mut b = block_bytes(h);
            if b.len() < 16 {
                return 0;
            }
            let hmf = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
            let n = unsafe { CopyMetaFileA(hmf, 0) };
            if n == 0 {
                return 0;
            }
            b[12..16].copy_from_slice(&n.to_le_bytes());
            new_block(&b, flags)
        }
        CF_PALETTE => unsafe {
            let n = GetPaletteEntries(h, 0, 0, core::ptr::null_mut());
            let mut v = alloc::vec![0u32; n as usize + 1];
            v[0] = 0x300 | n << 16;
            GetPaletteEntries(h, 0, n, v.as_mut_ptr().add(1));
            CreatePalette(v.as_ptr())
        },
        _ => new_block(&block_bytes(h), flags),
    }
}

/// A stream's bytes, from its start.
pub fn stream_bytes(s: u32) -> Vec<u8> {
    let mut v = Vec::new();
    let mut buf = alloc::vec![0u8; 16384];
    unsafe { call_method(s, 5, &[0, 0, 0, 0]) };
    loop {
        let mut got = 0u32;
        let r = unsafe { call_method(s, 3, &[buf.as_mut_ptr() as u32, buf.len() as u32, &mut got as *mut u32 as u32]) };
        if r & 0x8000_0000 != 0 || got == 0 {
            return v;
        }
        v.extend_from_slice(&buf[..got as usize]);
    }
}

const STGM_CREATE_RW: u32 = 0x1012;
const STGM_RW: u32 = 0x12;

/// A compound file in memory and the block it is in: (ILockBytes,
/// IStorage), empty or with `b`.
pub fn memory_storage(b: Option<&[u8]>) -> Option<(u32, u32)> {
    let (mut lb, mut stg) = (0u32, 0u32);
    let g = b.map_or(0, |b| new_block(b, GMEM_MOVEABLE_SHARE));
    unsafe {
        if crate::ole2::CreateILockBytesOnHGlobal(g, 1, &mut lb) != S_OK {
            return None;
        }
        let r = if b.is_some() {
            crate::storage::StgOpenStorageOnILockBytes(lb, 0, STGM_RW, 0, 0, &mut stg)
        } else {
            crate::storage::StgCreateDocfileOnILockBytes(lb, STGM_CREATE_RW, 0, &mut stg)
        };
        if r != S_OK {
            crate::release(lb);
            return None;
        }
    }
    Some((lb, stg))
}

/// A clipboard handle from `data`'s format `f` (0: it has none).
fn render(data: u32, f: &Format) -> u32 {
    let mut med = [0u32; 3];
    if f[4] & (TYMED_HGLOBAL | TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF) == 0 && f[4] & TYMED_ISTORAGE != 0 {
        let Some((lb, stg)) = memory_storage(None) else { return 0 };
        let mut ff = *f;
        ff[4] = TYMED_ISTORAGE;
        let mut here = [TYMED_ISTORAGE, stg, 0];
        let mut ok = unsafe { call_method(data, 4, &[ff.as_ptr() as u32, here.as_mut_ptr() as u32]) } == S_OK;
        if !ok && unsafe { call_method(data, 3, &[ff.as_ptr() as u32, med.as_mut_ptr() as u32]) } == S_OK {
            if med[0] == TYMED_ISTORAGE {
                ok = unsafe { call_method(med[1], 7, &[0, 0, 0, stg]) } == S_OK;
            }
            unsafe { crate::ole2::ReleaseStgMedium(med.as_mut_ptr()) };
        }
        unsafe {
            call_method(stg, 9, &[0]);
            crate::release(stg);
        }
        let mut g = 0u32;
        unsafe { crate::ole2::GetHGlobalFromILockBytes(lb, &mut g) };
        let h = if ok && g != 0 { new_block(&block_bytes(g), GMEM_MOVEABLE_SHARE) } else { 0 };
        unsafe { crate::release(lb) };
        return h;
    }
    let mut ff = *f;
    ff[4] &= !TYMED_ISTORAGE;
    if unsafe { call_method(data, 3, &[ff.as_ptr() as u32, med.as_mut_ptr() as u32]) } != S_OK {
        // Some give a stream (a link source) only into one they are handed.
        if ff[4] & TYMED_ISTREAM == 0 || unsafe { crate::ole2::CreateStreamOnHGlobal(0, 1, &mut med[1]) } != S_OK {
            return 0;
        }
        (ff[4], med[0], med[2]) = (TYMED_ISTREAM, TYMED_ISTREAM, 0);
        let r = unsafe { call_method(data, 4, &[ff.as_ptr() as u32, med.as_mut_ptr() as u32]) };
        if r != S_OK {
            unsafe { crate::ole2::ReleaseStgMedium(med.as_mut_ptr()) };
            return 0;
        }
    }
    let h = match med[0] {
        TYMED_ISTREAM => new_block(&stream_bytes(med[1]), GMEM_MOVEABLE_SHARE),
        TYMED_HGLOBAL | TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF => {
            if med[2] == 0 {
                // The caller's: it goes to the clipboard.
                return med[1];
            }
            OleDuplicateData(med[1], f[0], 0)
        }
        _ => 0,
    };
    unsafe { crate::ole2::ReleaseStgMedium(med.as_mut_ptr()) };
    h
}

// ---- The clipboard window ----

struct Ole {
    /// Our hidden windows, one a thread: (thread, window).
    wins: Vec<(u32, u32)>,
    /// What OleSetClipboard put there (a reference), and its window.
    data: u32,
    owner: u32,
    formats: Vec<Format>,
}

static OLE: Global<Ole> = Global::new(Ole { wins: Vec::new(), data: 0, owner: 0, formats: Vec::new() });

fn window() -> u32 {
    let tid = unsafe { GetCurrentThreadId() };
    if let Some(h) = OLE.with(|o| o.wins.iter().find(|w| w.0 == tid).map(|w| w.1)) {
        if unsafe { IsWindow(h) } != 0 {
            return h;
        }
    }
    let name = c"CLIPBRDWNDCLASS".as_ptr() as *const u8;
    // WNDCLASS: style, procedure, extra bytes, instance, icon, cursor,
    // brush, menu, name.
    let wc = [0, __clip_proc as *const () as u32, 0, 0, 0, 0, 0, 0, 0, name as u32];
    let h = unsafe {
        RegisterClassA(wc.as_ptr());
        CreateWindowExA(0, name, c"".as_ptr() as *const u8, 0x8000_0000, 0, 0, 0, 0, 0, 0, 0, 0)
    };
    OLE.with(|o| {
        o.wins.retain(|w| w.0 != tid);
        o.wins.push((tid, h));
    });
    h
}

/// The data object on the clipboard, if it is `h`'s, with a reference.
fn current(h: u32) -> Option<(u32, Vec<Format>)> {
    let r = OLE.with(|o| (o.data != 0 && o.owner == h).then(|| (o.data, o.formats.clone())));
    if let Some((d, _)) = &r {
        unsafe { crate::add_ref(*d) };
    }
    r
}

fn forget() {
    let d = OLE.with(|o| {
        o.formats.clear();
        o.owner = 0;
        core::mem::take(&mut o.data)
    });
    if d != 0 {
        unsafe { crate::release(d) };
    }
}

extern "stdcall" fn clip_proc(h: u32, m: u32, w: u32, l: u32) -> u32 {
    match m {
        WM_RENDERFORMAT => {
            if let Some((d, fs)) = current(h) {
                if let Some(f) = fs.iter().find(|f| f[0] == w) {
                    let g = render(d, f);
                    if g != 0 {
                        unsafe { SetClipboardData(w, g) };
                    }
                }
                unsafe { crate::release(d) };
            }
            0
        }
        WM_RENDERALLFORMATS => {
            flush(h);
            0
        }
        WM_DESTROYCLIPBOARD => {
            if OLE.with(|o| o.owner == h) {
                forget();
            }
            0
        }
        _ => unsafe { DefWindowProcA(h, m, w, l) },
    }
}

thunk!(__clip_proc, clip_proc, 4);

/// Render everything window `h`'s data object offered.
fn flush(h: u32) -> u32 {
    let Some((d, fs)) = current(h) else { return S_OK };
    let ok = unsafe { OpenClipboard(h) } != 0;
    if ok {
        for f in &fs {
            let g = render(d, f);
            if g != 0 {
                unsafe { SetClipboardData(f[0], g) };
            }
        }
        unsafe { CloseClipboard() };
    }
    unsafe { crate::release(d) };
    if ok { S_OK } else { CLIPBRD_E_CANT_OPEN }
}

/// The formats a data object gives (IEnumFORMATETC over DATADIR_GET).
fn formats_of(data: u32) -> Vec<Format> {
    let mut v: Vec<Format> = Vec::new();
    let mut e = 0u32;
    if unsafe { call_method(data, 8, &[1, &mut e as *mut u32 as u32]) } != S_OK || e == 0 {
        return v;
    }
    loop {
        let mut f = [0u32; 5];
        let mut got = 0u32;
        let r = unsafe { call_method(e, 3, &[1, f.as_mut_ptr() as u32, &mut got as *mut u32 as u32]) };
        if r != S_OK || v.len() > 256 {
            break;
        }
        if f[1] != 0 {
            crate::com::CoTaskMemFree(f[1] as *mut u8);
        }
        f[0] &= 0xffff;
        f[1] = 0;
        v.push(f);
    }
    unsafe { crate::release(e) };
    v
}

/// OleSetClipboard(pDataObj): its formats go on the clipboard (0: the
/// clipboard is emptied).
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleSetClipboard(data: u32) -> u32 {
    let h = window();
    if unsafe { OpenClipboard(h) } == 0 {
        return CLIPBRD_E_CANT_OPEN;
    }
    let mut fs: Vec<Format> = Vec::new();
    if data != 0 {
        unsafe { crate::add_ref(data) };
        for f in formats_of(data) {
            // One item a format; not those only a file or nothing holds.
            if f[4] & !2 != 0 && !fs.iter().any(|x| x[0] == f[0]) {
                fs.push(f);
            }
        }
    }
    forget();
    unsafe { EmptyClipboard() };
    OLE.with(|o| {
        o.data = data;
        o.owner = h;
        o.formats = fs.clone();
    });
    for f in &fs {
        unsafe { SetClipboardData(f[0], 0) };
    }
    unsafe { CloseClipboard() };
    if crate::tracing() {
        crate::trace(format_args!("OleSetClipboard {data:#x}: {fs:x?}"));
    }
    S_OK
}

/// OleFlushClipboard: the data stays without its data object.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleFlushClipboard() -> u32 {
    let h = OLE.with(|o| if o.data != 0 { o.owner } else { 0 });
    if h == 0 {
        return S_OK;
    }
    let r = flush(h);
    if r == S_OK {
        forget();
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OleIsCurrentClipboard(data: u32) -> u32 {
    let (d, h) = OLE.with(|o| (o.data, o.owner));
    if data != 0 && d == data && unsafe { GetClipboardOwner() } == h { S_OK } else { S_FALSE }
}

// ---- IEnumFORMATETC ----

#[repr(C)]
struct EnumFmt {
    vtbl: *const u32,
    refs: u32,
    at: usize,
    list: Vec<Format>,
}

pub fn new_enum(list: Vec<Format>, at: usize) -> u32 {
    Box::into_raw(Box::new(EnumFmt { vtbl: ENUM_VTBL.ptr(), refs: 1, at, list })) as u32
}

unsafe fn query_one(this: *mut u32, iid: *const Guid, o: *mut u32, own: &Guid) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        if *iid == IID_IUNKNOWN || *iid == *own {
            *this.add(1) += 1;
            *o = this as u32;
            S_OK
        } else {
            *o = 0;
            E_NOINTERFACE
        }
    }
}

extern "stdcall" fn add_ref_n(this: *mut u32) -> u32 {
    unsafe {
        *this.add(1) += 1;
        *this.add(1)
    }
}

unsafe extern "stdcall" fn ef_query(this: *mut u32, iid: *const Guid, o: *mut u32) -> u32 {
    unsafe { query_one(this, iid, o, &IID_IENUMFORMATETC) }
}

unsafe extern "stdcall" fn ef_release(this: *mut EnumFmt) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn ef_next(this: &mut EnumFmt, n: u32, p: *mut u32, got: *mut u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    let mut k = 0;
    while k < n && this.at < this.list.len() {
        unsafe { core::ptr::copy_nonoverlapping(this.list[this.at].as_ptr(), p.add(5 * k as usize), 5) };
        this.at += 1;
        k += 1;
    }
    if !got.is_null() {
        unsafe { *got = k };
    }
    if k == n { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn ef_skip(this: &mut EnumFmt, n: u32) -> u32 {
    let left = this.list.len() - this.at;
    this.at += left.min(n as usize);
    if n as usize <= left { S_OK } else { S_FALSE }
}

unsafe extern "stdcall" fn ef_reset(this: &mut EnumFmt) -> u32 {
    this.at = 0;
    S_OK
}

unsafe extern "stdcall" fn ef_clone(this: &mut EnumFmt, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = new_enum(this.list.clone(), this.at) };
    S_OK
}

thunk!(__ef_query, ef_query, 3);
thunk!(__ef_addref, add_ref_n, 1);
thunk!(__ef_release, ef_release, 1);
thunk!(__ef_next, ef_next, 4);
thunk!(__ef_skip, ef_skip, 2);
thunk!(__ef_reset, ef_reset, 1);
thunk!(__ef_clone, ef_clone, 2);

static ENUM_VTBL: Vtbl<7> = Vtbl([__ef_query, __ef_addref, __ef_release, __ef_next, __ef_skip, __ef_reset, __ef_clone]);

// ---- OleGetClipboard's data object ----

#[repr(C)]
struct ClipData {
    vtbl: *const u32,
    refs: u32,
}

/// The kinds of medium a clipboard format comes in.
fn tymeds(cf: u32) -> u32 {
    match cf {
        CF_BITMAP | CF_PALETTE => TYMED_GDI,
        CF_METAFILEPICT => TYMED_MFPICT,
        CF_ENHMETAFILE => TYMED_ENHMF,
        _ if cf == named(c"Embed Source") || cf == named(c"Embedded Object") => TYMED_ISTORAGE | TYMED_HGLOBAL,
        _ => TYMED_HGLOBAL | TYMED_ISTREAM,
    }
}

pub fn named(n: &core::ffi::CStr) -> u32 {
    unsafe { RegisterClipboardFormatA(n.as_ptr() as *const u8) }
}

/// This process's data object on the clipboard, with a reference.
fn live() -> Option<u32> {
    let h = OLE.with(|o| if o.data != 0 { o.owner } else { 0 });
    if h == 0 || unsafe { GetClipboardOwner() } != h {
        return None;
    }
    current(h).map(|x| x.0)
}

unsafe extern "stdcall" fn cd_query(this: *mut u32, iid: *const Guid, o: *mut u32) -> u32 {
    unsafe { query_one(this, iid, o, &IID_IDATAOBJECT) }
}

unsafe extern "stdcall" fn cd_release(this: *mut ClipData) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn cd_get(_this: u32, p: *const u32, med: *mut u32) -> u32 {
    if p.is_null() || med.is_null() {
        return E_INVALIDARG;
    }
    unsafe { core::ptr::write_bytes(med, 0, 3) };
    if let Some(d) = live() {
        let r = unsafe { call_method(d, 3, &[p as u32, med as u32]) };
        unsafe { crate::release(d) };
        if r == S_OK {
            return r;
        }
    }
    let f = unsafe { read_format(p) };
    if unsafe { IsClipboardFormatAvailable(f[0]) } == 0 {
        return DV_E_FORMATETC;
    }
    let have = tymeds(f[0]) | if f[4] & TYMED_ISTORAGE != 0 { TYMED_ISTORAGE } else { 0 };
    let want = f[4] & have;
    if want == 0 {
        return DV_E_TYMED;
    }
    if unsafe { OpenClipboard(window()) } == 0 {
        return CLIPBRD_E_CANT_OPEN;
    }
    let h = unsafe { GetClipboardData(f[0]) };
    let r = if h == 0 { None } else { medium(h, f[0], want) };
    unsafe { CloseClipboard() };
    match r {
        Some((t, v)) => {
            unsafe {
                *med = t;
                *med.add(1) = v;
            }
            S_OK
        }
        None => DV_E_FORMATETC,
    }
}

/// A copy of the clipboard's `h` in one of the mediums `want`.
fn medium(h: u32, cf: u32, want: u32) -> Option<(u32, u32)> {
    let gdi = want & (TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF);
    let (t, v) = if gdi != 0 {
        (gdi, OleDuplicateData(h, cf, 0))
    } else if want & TYMED_HGLOBAL != 0 {
        (TYMED_HGLOBAL, OleDuplicateData(h, cf, 0))
    } else if want & TYMED_ISTREAM != 0 {
        let mut s = 0u32;
        unsafe { crate::ole2::CreateStreamOnHGlobal(OleDuplicateData(h, cf, 0), 1, &mut s) };
        (TYMED_ISTREAM, s)
    } else {
        let (lb, stg) = memory_storage(Some(&block_bytes(h)))?;
        unsafe { crate::release(lb) };
        (TYMED_ISTORAGE, stg)
    };
    (v != 0).then_some((t, v))
}

/// GetDataHere: into the caller's storage, stream or global block.
unsafe extern "stdcall" fn cd_get_here(this: u32, p: *const u32, med: *mut u32) -> u32 {
    if p.is_null() || med.is_null() {
        return E_INVALIDARG;
    }
    let mut f = unsafe { read_format(p) };
    let (t, to) = unsafe { (*med, *med.add(1)) };
    f[4] = t;
    let mut m = [0u32; 3];
    let r = unsafe { cd_get(this, f.as_ptr(), m.as_mut_ptr()) };
    if r != S_OK {
        return r;
    }
    let r = match t {
        TYMED_ISTORAGE => unsafe { call_method(m[1], 7, &[0, 0, 0, to]) },
        TYMED_ISTREAM => {
            let b = stream_bytes(m[1]);
            unsafe { call_method(to, 4, &[b.as_ptr() as u32, b.len() as u32, 0]) }
        }
        TYMED_HGLOBAL => {
            let b = block_bytes(m[1]);
            let q = if unsafe { GlobalSize(to) } as usize >= b.len() { unsafe { GlobalLock(to) } } else { 0 };
            if q == 0 {
                0x8003_0070 // STG_E_MEDIUMFULL
            } else {
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), q as *mut u8, b.len());
                    GlobalUnlock(to);
                }
                S_OK
            }
        }
        _ => DV_E_TYMED,
    };
    unsafe { crate::ole2::ReleaseStgMedium(m.as_mut_ptr()) };
    r
}

unsafe extern "stdcall" fn cd_query_get(_this: u32, p: *const u32) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if let Some(d) = live() {
        let r = unsafe { call_method(d, 5, &[p as u32]) };
        unsafe { crate::release(d) };
        if r == S_OK {
            return r;
        }
    }
    let f = unsafe { read_format(p) };
    if f[2] != 1 || unsafe { IsClipboardFormatAvailable(f[0]) } == 0 {
        DV_E_FORMATETC
    } else if f[4] & tymeds(f[0]) == 0 {
        DV_E_TYMED
    } else {
        S_OK
    }
}

unsafe extern "stdcall" fn cd_canonical(_this: u32, p: *const u32, o: *mut u32) -> u32 {
    if p.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(p, o, 5);
        *o.add(1) = 0;
    }
    DATA_S_SAMEFORMATETC
}

extern "stdcall" fn cd_set(_this: u32, _f: u32, _m: u32, _release: u32) -> u32 {
    E_NOTIMPL
}

unsafe extern "stdcall" fn cd_enum(_this: u32, dir: u32, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 };
    if dir != 1 {
        return E_NOTIMPL;
    }
    let mut v = Vec::new();
    if let Some(d) = live() {
        v = formats_of(d);
        unsafe { crate::release(d) };
    } else if unsafe { OpenClipboard(window()) } != 0 {
        let mut f = 0;
        loop {
            f = unsafe { EnumClipboardFormats(f) };
            if f == 0 {
                break;
            }
            v.push(format(f, tymeds(f)));
        }
        unsafe { CloseClipboard() };
    }
    unsafe { *o = new_enum(v, 0) };
    S_OK
}

extern "stdcall" fn cd_advise(_this: u32, _f: u32, _fl: u32, _sink: u32, _conn: u32) -> u32 {
    OLE_E_ADVISENOTSUPPORTED
}

extern "stdcall" fn cd_unadvise(_this: u32, _conn: u32) -> u32 {
    OLE_E_ADVISENOTSUPPORTED
}

extern "stdcall" fn cd_enum_advise(_this: u32, _o: u32) -> u32 {
    OLE_E_ADVISENOTSUPPORTED
}

thunk!(__cd_query, cd_query, 3);
thunk!(__cd_addref, add_ref_n, 1);
thunk!(__cd_release, cd_release, 1);
thunk!(__cd_get, cd_get, 3);
thunk!(__cd_get_here, cd_get_here, 3);
thunk!(__cd_query_get, cd_query_get, 2);
thunk!(__cd_canonical, cd_canonical, 3);
thunk!(__cd_set, cd_set, 4);
thunk!(__cd_enum, cd_enum, 3);
thunk!(__cd_advise, cd_advise, 5);
thunk!(__cd_unadvise, cd_unadvise, 2);
thunk!(__cd_enum_advise, cd_enum_advise, 2);

static DATA_VTBL: Vtbl<12> = Vtbl([
    __cd_query,
    __cd_addref,
    __cd_release,
    __cd_get,
    __cd_get_here,
    __cd_query_get,
    __cd_canonical,
    __cd_set,
    __cd_enum,
    __cd_advise,
    __cd_unadvise,
    __cd_enum_advise,
]);

/// OleGetClipboard(ppDataObj): an object giving what is there.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleGetClipboard(o: *mut u32) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = Box::into_raw(Box::new(ClipData { vtbl: DATA_VTBL.ptr(), refs: 1 })) as u32 };
    S_OK
}

// ---- Objects from data ----

fn has(data: u32, cf: u32, tymed: u32) -> bool {
    let f = format(cf, tymed);
    unsafe { call_method(data, 5, &[f.as_ptr() as u32]) == S_OK }
}

/// The embedded object's storage format a data object has.
fn embed_format(data: u32) -> Option<u32> {
    [c"Embedded Object", c"Embed Source"].iter().map(|n| named(n)).find(|&f| has(data, f, TYMED_ISTORAGE))
}

/// OleQueryCreateFromData: S_OK, an object can be embedded;
/// OLE_S_STATIC, only its picture; S_FALSE, neither.
#[unsafe(no_mangle)]
pub extern "stdcall" fn OleQueryCreateFromData(data: u32) -> u32 {
    if data == 0 {
        return E_INVALIDARG;
    }
    if embed_format(data).is_some() {
        S_OK
    } else if has(data, CF_METAFILEPICT, TYMED_MFPICT) || has(data, CF_ENHMETAFILE, TYMED_ENHMF) || has(data, CF_DIB, TYMED_HGLOBAL) || has(data, CF_BITMAP, TYMED_GDI) {
        OLE_S_STATIC
    } else {
        S_FALSE
    }
}

/// Whether a data object gives a format as a stream.
pub fn has_stream(data: u32, cf: u32) -> bool {
    has(data, cf, TYMED_ISTREAM)
}

/// A format's bytes that a data object gives as a stream: its own, or
/// written into ours.
pub fn stream_format(data: u32, cf: u32) -> Option<Vec<u8>> {
    let h = render(data, &format(cf, TYMED_ISTREAM));
    if h == 0 {
        return None;
    }
    let b = block_bytes(h);
    unsafe { crate::ole2::ReleaseStgMedium([TYMED_HGLOBAL, h, 0].as_mut_ptr()) };
    Some(b)
}

const IID_IPERSISTSTORAGE: Guid = Guid::ole(0x0000_010a);
const IID_IOLEOBJECT: Guid = Guid::ole(0x0000_0112);
const CTX_INPROC: u32 = 3;

/// An object of `clsid` on `stg` (`new`: InitNew, else Load), its client
/// site set. Only classes with an in-process server or handler.
unsafe fn on_storage(clsid: *const Guid, iid: *const Guid, site: u32, stg: u32, new: bool, o: *mut u32) -> u32 {
    if o.is_null() || iid.is_null() || stg == 0 {
        return E_INVALIDARG;
    }
    unsafe {
        *o = 0;
        let mut unk = 0u32;
        let r = crate::com::CoCreateInstance(clsid, 0, CTX_INPROC, &IID_IUNKNOWN, &mut unk);
        if r != S_OK {
            return r;
        }
        let ole = crate::query(unk, &IID_IOLEOBJECT);
        if ole != 0 {
            // SetClientSite
            call_method(ole, 3, &[site]);
            crate::release(ole);
        }
        let ps = crate::query(unk, &IID_IPERSISTSTORAGE);
        let mut r = if ps == 0 { E_NOINTERFACE } else { call_method(ps, if new { 5 } else { 6 }, &[stg]) };
        if ps != 0 {
            crate::release(ps);
        }
        if r & 0x8000_0000 == 0 {
            r = call_method(unk, 0, &[iid as u32, o as u32]);
        }
        crate::release(unk);
        r
    }
}

/// OleCreate(clsid, iid, renderopt, format, site, storage, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreate(clsid: *const Guid, iid: *const Guid, opt: u32, fmt: u32, site: u32, stg: u32, o: *mut u32) -> u32 {
    if clsid.is_null() {
        return E_INVALIDARG;
    }
    if stg != 0 {
        unsafe { crate::storage::WriteClassStg(stg, clsid as *const u8) };
    }
    let r = unsafe { on_storage(clsid, iid, site, stg, true, o) };
    if r != REGDB_E_CLASSNOTREG { r } else { unsafe { crate::handler::create(&*clsid, iid, opt, fmt as *const Format, site, stg, o) } }
}

/// OleLoad(storage, iid, site, ppv): the object a storage holds.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleLoad(stg: u32, iid: *const Guid, site: u32, o: *mut u32) -> u32 {
    if stg == 0 {
        return E_INVALIDARG;
    }
    let mut clsid = IID_IUNKNOWN;
    let r = unsafe { crate::storage::ReadClassStg(stg, &mut clsid as *mut Guid as *mut u8) };
    if r != S_OK {
        return r;
    }
    if clsid == crate::link::CLSID_STDOLELINK {
        return unsafe { crate::handler::load(&clsid, iid, site, stg, o) };
    }
    // Without an in-process server, the default handler shows the pictures
    // the object left.
    let r = unsafe { on_storage(&clsid, iid, site, stg, false, o) };
    if r != REGDB_E_CLASSNOTREG { r } else { unsafe { crate::handler::load(&clsid, iid, site, stg, o) } }
}

/// OleCreateFromData(data, iid, renderopt, format, site, storage, ppv)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleCreateFromData(data: u32, iid: *const Guid, _opt: u32, _fmt: u32, site: u32, stg: u32, o: *mut u32) -> u32 {
    if data == 0 || stg == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *o = 0 };
    let Some(cf) = embed_format(data) else { return DV_E_FORMATETC };
    let h = render(data, &format(cf, TYMED_ISTORAGE));
    if h == 0 {
        return DV_E_FORMATETC;
    }
    let src = memory_storage(Some(&block_bytes(h)));
    unsafe {
        crate::ole2::ReleaseStgMedium([TYMED_HGLOBAL, h, 0].as_mut_ptr());
    }
    let Some((lb, from)) = src else { return E_OUTOFMEMORY };
    let r = unsafe { call_method(from, 7, &[0, 0, 0, stg]) };
    unsafe {
        crate::release(from);
        crate::release(lb);
    }
    if r != S_OK {
        return r;
    }
    unsafe { OleLoad(stg, iid, site, o) }
}

// (Links: link.rs.)

// ---- OLE 1 ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CoIsOle1Class(_clsid: u32) -> i32 {
    0
}

/// OleDoAutoConvert(storage, pclsidNew): the class stays (no class here
/// has an AutoConvertTo entry): REGDB_E_KEYMISSING, as Windows says then.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OleDoAutoConvert(stg: u32, o: *mut u8) -> u32 {
    if stg == 0 || o.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { crate::storage::ReadClassStg(stg, o) };
    if r != S_OK { r } else { 0x8004_0152 }
}

/// CreateFormatEnumerator(n, formats, ppenum): URLMON's, and SHELL32's
/// SHCreateStdEnumFmtEtc.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFormatEnumerator(n: u32, list: *const u32, o: *mut u32) -> u32 {
    if o.is_null() || (list.is_null() && n != 0) {
        return E_INVALIDARG;
    }
    let v = (0..n as usize).map(|k| unsafe { read_format(list.add(5 * k)) }).collect();
    unsafe { *o = new_enum(v, 0) };
    S_OK
}
